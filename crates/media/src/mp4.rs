//! Reads MP4, of which any number of bytes may come at a time: ISO/IEC 14496-12
//! and <https://w3c.github.io/mse-byte-stream-format-isobmff/>
//!
//! A file says at its start or end where all frames are. A stream has fragments
//! that each say so for a few seconds. Everything that is counted in a file is
//! checked against the bytes that are there before room is made for it.

use crate::reader::FAR;
use crate::reader::{Format, Go};
use crate::webm::{Event, Start};
use crate::{Broken, Codec, Coded, Look, Nanos, SECOND, Track, Use};
use std::collections::VecDeque;
use std::sync::Arc;

/// The longest that a frame can be.
const MAX_FRAME: u32 = 32 << 20;
/// The longest that a list of frames can be.
const MAX_LIST: u64 = 32 << 20;
const MAX_TRACKS: usize = 64;
/// How many frames a fragment can have.
const MAX_FRAGMENT: usize = 1 << 18;
/// Frames that nothing tells the length of.
const USUAL_LENGTH: Nanos = SECOND / 30;
/// No time is further from the start than this, as in WebM.
const MAX_TIME: Nanos = 1 << 60;
/// How many frames are looked at to find one, which is more than a day of film.
const MAX_LOOKS: usize = 1 << 22;

type Kind = [u8; 4];

fn broken<T>(why: &'static str) -> Result<T, Broken> {
    Err(Broken(why))
}

/// Numbers one after the other.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], Broken> {
        let Some((taken, rest)) = self.0.split_at_checked(count) else {
            return broken("a box ends early");
        };
        self.0 = rest;
        Ok(taken)
    }

    /// A number with so many bytes, at most 8.
    fn number(&mut self, bytes: usize) -> Result<u64, Broken> {
        Ok(self.take(bytes)?.iter().fold(0, |value, byte| value << 8 | u64::from(*byte)))
    }

    fn byte(&mut self) -> Result<u8, Broken> {
        Ok(self.number(1)? as u8)
    }

    fn short(&mut self) -> Result<u16, Broken> {
        Ok(self.number(2)? as u16)
    }

    fn long(&mut self) -> Result<u32, Broken> {
        Ok(self.number(4)? as u32)
    }

    /// The version and flags that many boxes start with.
    fn version(&mut self) -> Result<(u8, u32), Broken> {
        Ok((self.byte()?, self.number(3)? as u32))
    }

    /// A number that has 8 bytes from version 1 on, and 4 before.
    fn wide(&mut self, version: u8) -> Result<u64, Broken> {
        self.number(if version > 0 { 8 } else { 4 })
    }

    /// Rows of numbers, after how many there are.
    fn rows<const N: usize>(&mut self) -> Result<Vec<[u32; N]>, Broken> {
        let count = self.long()? as usize;
        let Some(bytes) = count.checked_mul(4 * N).and_then(|length| self.0.get(..length)) else {
            return broken("a list is longer than its box");
        };
        let row = |row: &[u8]| {
            std::array::from_fn(|at| {
                let at = 4 * at;
                u32::from_be_bytes([row[at], row[at + 1], row[at + 2], row[at + 3]])
            })
        };
        Ok(bytes.chunks_exact(4 * N).map(row).collect())
    }
}

/// The boxes in one that is all there.
struct Boxes<'a>(&'a [u8]);

impl<'a> Iterator for Boxes<'a> {
    type Item = Result<(Kind, &'a [u8]), Broken>;

    fn next(&mut self) -> Option<Self::Item> {
        // Some end with a few bytes that are no box.
        let whole = std::mem::take(&mut self.0);
        if whole.len() < 8 {
            return None;
        }
        Some(match head(whole) {
            Ok(Some((kind, start, size))) => {
                let end = size.map_or(Some(whole.len()), |size| usize::try_from(size).ok());
                match end.and_then(|end| whole.split_at_checked(end)) {
                    Some((this, rest)) => {
                        self.0 = rest;
                        Ok((kind, &this[start..]))
                    }
                    None => broken("a box is longer than what it is in"),
                }
            }
            Ok(None) => broken("a box ends early"),
            Err(error) => Err(error),
        })
    }
}

fn find<'a>(bytes: &'a [u8], wanted: &Kind) -> Result<Option<&'a [u8]>, Broken> {
    for part in Boxes(bytes) {
        let (kind, content) = part?;
        if kind == *wanted {
            return Ok(Some(content));
        }
    }
    Ok(None)
}

fn need<'a>(bytes: &'a [u8], wanted: &Kind) -> Result<&'a [u8], Broken> {
    find(bytes, wanted)?.ok_or(Broken("a box is missing"))
}

/// Reads the start of a box: what it is, where its content starts, and how long
/// it is with that start. `None` for the length if it goes on to the end.
fn head(bytes: &[u8]) -> Result<Option<(Kind, usize, Option<u64>)>, Broken> {
    let Some((first, rest)) = bytes.split_first_chunk::<8>() else { return Ok(None) };
    let [a, b, c, d, kind @ ..] = *first;
    if !kind.iter().all(|byte| matches!(byte, b' '..=b'~' | 0xA9)) {
        return broken("there is no such box");
    }
    let (start, size) = match u32::from_be_bytes([a, b, c, d]) {
        0 => return Ok(Some((kind, 8, None))),
        1 => match rest.first_chunk() {
            Some(size) => (16, u64::from_be_bytes(*size)),
            None => return Ok(None),
        },
        size => (8, size.into()),
    };
    if size < start as u64 {
        return broken("a box is shorter than its start");
    }
    Ok(Some((kind, start, Some(size))))
}

/// A time in ticks, of which there are `scale` a second.
fn nanos(ticks: i64, scale: u32) -> Nanos {
    let time = i128::from(ticks) * i128::from(SECOND) / i128::from(scale.max(1));
    time.clamp(-i128::from(MAX_TIME), MAX_TIME.into()) as Nanos
}

fn ticks(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// Where a frame is, and when.
#[derive(Clone, Copy, Debug)]
struct Sample {
    place: u64,
    size: u32,
    /// Which of the descriptions of the track it has, from 0.
    look: usize,
    /// When it is decoded, in ticks.
    order: i64,
    /// How much later it is shown.
    later: i32,
    duration: u32,
    is_key: bool,
}

/// Where it is in a list that says something for so many frames each.
#[derive(Clone, Copy, Default)]
struct Step {
    row: usize,
    left: u32,
    value: u32,
}

impl Step {
    fn next(&mut self, rows: &[[u32; 2]]) -> u32 {
        while self.left == 0 {
            match rows.get(self.row) {
                Some([count, value]) => (self.left, self.value) = (*count, *value),
                None => return 0,
            }
            self.row += 1;
        }
        self.left -= 1;
        self.value
    }
}

/// Where the frames of a track are in a whole file.
struct Lists {
    durations: Vec<[u32; 2]>,
    delays: Vec<[u32; 2]>,
    /// `None` if decoding can start with each.
    keys: Option<Vec<[u32; 1]>>,
    /// The size of all, unless that is 0.
    size: u32,
    sizes: Vec<[u32; 1]>,
    count: u32,
    chunks: Vec<u64>,
    /// From which chunk on, how many frames are in each, and their description.
    runs: Vec<[u32; 3]>,
}

/// Where it is in those lists.
#[derive(Clone, Copy, Default)]
struct Cursor {
    duration: Step,
    delay: Step,
    /// The next row of these.
    key: usize,
    run: usize,
    /// The row that counts now.
    now: [u32; 3],
    /// How many frames and chunks there were.
    at: u32,
    chunk: usize,
    /// How many are left in this chunk, and where the next of them is.
    left: u32,
    place: u64,
    order: i64,
}

/// The frames of a track. They are only looked up one after the other, as a few
/// bytes can stand for very many.
struct Table {
    lists: Arc<Lists>,
    at: Cursor,
}

impl Table {
    fn new(bytes: &[u8]) -> Result<Self, Broken> {
        let list = |kind: &Kind| -> Result<Option<Fields>, Broken> {
            let Some(content) = find(bytes, kind)? else { return Ok(None) };
            let mut fields = Fields(content);
            fields.version()?;
            Ok(Some(fields))
        };
        let missing = Broken("a list of frames is missing");
        let durations = list(b"stts")?.ok_or(missing)?.rows()?;
        let delays = list(b"ctts")?.map_or(Ok(Vec::new()), |mut list| list.rows())?;
        let keys = list(b"stss")?.map(|mut list| list.rows()).transpose()?;
        let mut sizes = list(b"stsz")?.ok_or(missing)?;
        let size = sizes.long()?;
        let (count, sizes) = if size > 0 {
            (sizes.long()?, Vec::new())
        } else {
            let sizes = sizes.rows()?;
            (sizes.len() as u32, sizes)
        };
        let chunks = match list(b"stco")? {
            Some(mut list) => list.rows()?.into_iter().map(|[place]| place.into()).collect(),
            None => {
                let rows = list(b"co64")?.ok_or(missing)?.rows()?;
                rows.into_iter().map(|[high, low]| u64::from(high) << 32 | u64::from(low)).collect()
            }
        };
        let runs = list(b"stsc")?.ok_or(missing)?.rows()?;
        let lists = Lists { durations, delays, keys, size, sizes, count, chunks, runs };
        Ok(Self { lists: lists.into(), at: Cursor::default() })
    }

    /// The same from the start on.
    fn anew(&self) -> Self {
        Self { lists: self.lists.clone(), at: Cursor::default() }
    }
}

impl Iterator for Table {
    type Item = Sample;

    fn next(&mut self) -> Option<Sample> {
        let (lists, at) = (&*self.lists, &mut self.at);
        if at.at >= lists.count {
            return None;
        }
        while at.left == 0 {
            at.place = *lists.chunks.get(at.chunk)?;
            at.chunk += 1;
            while let Some(run) = lists.runs.get(at.run).filter(|run| run[0] as usize <= at.chunk) {
                at.now = *run;
                at.run += 1;
            }
            at.left = at.now[1];
        }
        let size = if lists.size > 0 { lists.size } else { lists.sizes.get(at.at as usize)?[0] };
        at.at += 1;
        at.left -= 1;
        let is_key = match &lists.keys {
            Some(keys) => {
                while keys.get(at.key).is_some_and(|key| key[0] < at.at) {
                    at.key += 1;
                }
                keys.get(at.key) == Some(&[at.at])
            }
            None => true,
        };
        let duration = at.duration.next(&lists.durations);
        let sample = Sample {
            place: at.place,
            size,
            look: at.now[2].saturating_sub(1) as usize,
            order: at.order,
            later: at.delay.next(&lists.delays) as i32,
            duration,
            is_key,
        };
        at.place = at.place.saturating_add(size.into());
        at.order = at.order.saturating_add(duration.into());
        Some(sample)
    }
}

/// What frames of a fragment are like if nothing else is said.
#[derive(Clone, Copy, Default)]
struct Usual {
    look: u32,
    duration: u32,
    size: u32,
    flags: u32,
}

impl Usual {
    const NOT_KEY: u32 = 0x1_0000;
}

/// A track that can be played.
struct Lane {
    number: u32,
    /// One for each description that frames can have.
    tracks: Vec<Arc<Track>>,
    /// How many ticks a second has.
    scale: u32,
    /// How much later than its frames say it is shown, in ticks.
    shift: i64,
    usual: Usual,
    /// When the next fragment starts if it does not say so.
    order: i64,
    table: Option<Table>,
    /// The next frame of the table.
    next: Option<Sample>,
    /// The frames of the fragment.
    fragment: VecDeque<Sample>,
}

impl Lane {
    fn first(&self) -> Option<&Sample> {
        self.next.as_ref().or_else(|| self.fragment.front())
    }

    fn pop(&mut self) -> Option<Sample> {
        let sample = self.next.take().or_else(|| self.fragment.pop_front());
        self.look_up();
        sample
    }

    /// Finds the next frame of the table that is not empty.
    fn look_up(&mut self) {
        self.next = self.table.as_mut().and_then(|table| table.find(|sample| sample.size > 0));
    }

    /// When a frame is shown.
    fn time(&self, sample: &Sample) -> Nanos {
        let order = sample.order.saturating_add(self.shift);
        nanos(order.saturating_add(sample.later.into()), self.scale)
    }

    fn is_key(&self, sample: &Sample) -> bool {
        // Some say otherwise for sound, where it makes no difference.
        sample.is_key || self.tracks.first().is_some_and(|track| matches!(track.kind, Use::Sound { .. }))
    }

    /// Where in the table the frame is that decoding starts with to be right at
    /// some time, and where that is in the file. `None` without any frames.
    fn find(&self, time: Nanos) -> Option<(Cursor, u64)> {
        let mut table = self.table.as_ref()?.anew();
        let mut found = None;
        for _ in 0..MAX_LOOKS {
            let before = table.at;
            let Some(sample) = table.next() else { break };
            if sample.size == 0 || !self.is_key(&sample) {
                continue;
            }
            let start = self.time(&sample);
            if found.is_some() && start > time {
                break;
            }
            found = Some((before, sample.place));
        }
        found
    }

    fn frame(&self, sample: &Sample, data: &[u8]) -> Result<Coded, Broken> {
        let Some(track) = self.tracks.get(sample.look) else {
            return broken("nothing says what a frame is");
        };
        let order = sample.order.saturating_add(self.shift);
        let time = order.saturating_add(sample.later.into());
        let end = nanos(time.saturating_add(sample.duration.into()), self.scale);
        let time = nanos(time, self.scale);
        Ok(Coded {
            track: track.clone(),
            time,
            order: nanos(order, self.scale),
            duration: if end > time { end - time } else { USUAL_LENGTH },
            is_key: self.is_key(sample),
            discard: 0,
            run: 0,
            data: data.into(),
        })
    }
}

/// Reads one file or stream.
#[derive(Default)]
pub struct Reader {
    /// What has come and is not read yet.
    waiting: Vec<u8>,
    /// Where that starts, from the start of the file.
    place: u64,
    /// How much to pass over.
    skip: u64,
    /// Where the data that is being read ends.
    data: Option<u64>,
    /// Data that came before it was known what is in it, and where it starts.
    early: Vec<(u64, Vec<u8>)>,
    has_started: bool,
    lanes: Vec<Lane>,
    /// Whether it comes from a script, which may only add fragments.
    is_strict: bool,
    /// Whether any part of the file can be had, and not just one after the other.
    has_parts: bool,
    /// Whether it passed over frames for that reason.
    has_passed: bool,
}

impl Reader {
    pub fn new(has_parts: bool) -> Self {
        Self { has_parts, ..Self::default() }
    }

    pub fn strict() -> Self {
        Self { is_strict: true, ..Self::default() }
    }

    /// Reads on. What is not all there waits for the next bytes.
    pub fn push(&mut self, bytes: &[u8], tell: &mut dyn FnMut(Event)) -> Result<(), Broken> {
        let passed = self.skip.min(bytes.len() as u64);
        self.skip -= passed;
        self.place = self.place.saturating_add(passed);
        self.waiting.extend_from_slice(&bytes[passed as usize..]);
        let waiting = std::mem::take(&mut self.waiting);
        let mut left = &waiting[..];
        let result = loop {
            match self.step(left, tell) {
                // Nothing more can be done with what is there.
                Ok(0) => break Ok(()),
                Ok(used) => {
                    let here = used.min(left.len() as u64);
                    left = &left[here as usize..];
                    self.skip = used - here;
                    self.place = self.place.saturating_add(here);
                    if self.skip > 0 {
                        break Ok(());
                    }
                }
                Err(error) => break Err(error),
            }
        };
        let used = waiting.len() - left.len();
        self.waiting = waiting;
        self.waiting.drain(..used);
        result
    }

    /// Where the next byte that it needs is.
    pub fn next_place(&self) -> u64 {
        self.place.saturating_add(self.skip).saturating_add(self.waiting.len() as u64)
    }

    /// Goes on with the byte at some place of the file.
    pub fn jump(&mut self, place: u64) {
        self.finish();
        self.has_passed = false;
        self.place = place;
    }

    /// Goes to where decoding can start to be right at some time, and returns
    /// where that is. `None` if nothing says that.
    pub fn find(&mut self, time: Nanos) -> Option<u64> {
        // Decoders of sound need a little from before it.
        let early = |lane: &Lane| match lane.tracks.first().map(|track| &track.kind) {
            Some(Use::Sound { .. }) => time.saturating_sub(SECOND / 5),
            _ => time,
        };
        let found: Vec<_> = self.lanes.iter().map(|lane| lane.find(early(lane))).collect();
        let place = found.iter().flatten().map(|(_, place)| *place).min()?;
        self.jump(place);
        // The lists say where everything is, whatever boxes it is in.
        self.data = Some(u64::MAX);
        for (lane, found) in self.lanes.iter_mut().zip(found) {
            if let (Some(table), Some((at, _))) = (&mut lane.table, found) {
                table.at = at;
                lane.look_up();
            }
        }
        Some(place)
    }

    /// What is to be passed over does not come.
    pub fn pass(&mut self) {
        self.place = self.place.saturating_add(std::mem::take(&mut self.skip));
    }

    /// Whether the lists have no more frames of a track.
    pub fn is_over(&self, number: u64) -> bool {
        let lane = self.lanes.iter().find(|lane| u64::from(lane.number) == number);
        lane.is_some_and(|lane| lane.next.is_none() && lane.table.as_ref().is_some_and(|t| t.at.at > 0))
    }

    pub fn has_passed(&self) -> bool {
        self.has_passed
    }

    /// When the first frame of a track is shown.
    pub fn begins(&self, number: u64) -> Option<Nanos> {
        let lane = self.lanes.iter().find(|lane| u64::from(lane.number) == number)?;
        let first = lane.table.as_ref()?.anew().take(MAX_LOOKS).find(|sample| sample.size > 0)?;
        Some(lane.time(&first))
    }

    /// Whether it is in the middle of a fragment, or of something smaller.
    pub fn is_inside(&self) -> bool {
        !self.waiting.is_empty()
            || self.skip > 0
            || self.data.is_some()
            || self.lanes.iter().any(|lane| !lane.fragment.is_empty())
    }

    /// Nothing more comes, or it starts anew. The tracks stay known.
    pub fn finish(&mut self) {
        self.waiting.clear();
        self.early.clear();
        self.skip = 0;
        self.data = None;
        self.lanes.iter_mut().for_each(|lane| lane.fragment.clear());
    }

    /// Reads one thing, and returns how many bytes that were, which can be more
    /// than there are.
    fn step(&mut self, bytes: &[u8], tell: &mut dyn FnMut(Event)) -> Result<u64, Broken> {
        if let Some(end) = self.data {
            return self.read_data(bytes, end, tell);
        }
        let Some((kind, start, size)) = head(bytes)? else { return Ok(0) };
        if size.is_none() && self.is_strict {
            return broken("a box of a stream has no end");
        }
        if kind == *b"mdat" {
            if let Some(size) = size.filter(|size| self.has_parts && !self.has_started && *size > FAR) {
                // What it is comes after it.
                self.has_passed = true;
                return Ok(size);
            }
            self.data = Some(size.map_or(u64::MAX, |size| self.place.saturating_add(size)));
            if !self.has_started {
                if self.is_strict {
                    return broken("frames come before what they are");
                }
                self.early.push((self.place + start as u64, Vec::new()));
            }
            return Ok(start as u64);
        }
        // What else goes on to the end says nothing.
        let size = size.unwrap_or(u64::MAX);
        if !matches!(&kind, b"moov" | b"moof") {
            return Ok(size);
        }
        if size > MAX_LIST {
            return broken("a list of frames is too long");
        }
        let Some(content) = bytes.get(start..size as usize) else { return Ok(0) };
        if kind == *b"moov" {
            self.start(content, tell)?;
            for (place, data) in std::mem::take(&mut self.early) {
                self.read_early(place, &data, tell)?;
            }
        } else {
            tell(Event::Cluster);
            self.read_fragment(content)?;
        }
        Ok(size)
    }

    /// The track whose next frame comes first.
    fn first(&mut self) -> Option<(&mut Lane, Sample)> {
        let lanes = self.lanes.iter_mut();
        lanes.filter_map(|lane| lane.first().copied().map(|first| (lane, first))).min_by_key(|(_, s)| s.place)
    }

    fn read_data(&mut self, bytes: &[u8], end: u64, tell: &mut dyn FnMut(Event)) -> Result<u64, Broken> {
        let place = self.place;
        if !self.has_started {
            let count = (end - place).min(bytes.len() as u64);
            if let Some((_, data)) = self.early.last_mut() {
                data.extend_from_slice(&bytes[..count as usize]);
            }
            if place + count == end {
                self.data = None;
                // It may be empty, and still has to go on.
                return if count > 0 { Ok(count) } else { self.step(bytes, tell) };
            }
            return Ok(count);
        }
        let Some((lane, sample)) = self.first().filter(|(_, sample)| sample.place < end) else {
            self.data = None;
            return if end > place { Ok(end - place) } else { self.step(bytes, tell) };
        };
        check(&sample, place, end)?;
        if sample.place > place {
            return Ok(sample.place - place);
        }
        let Some(data) = bytes.get(..sample.size as usize) else { return Ok(0) };
        lane.pop();
        tell(Event::Frame(lane.frame(&sample, data)?));
        Ok(data.len() as u64)
    }

    /// Finds the frames in data that came before the list of them.
    fn read_early(&mut self, start: u64, data: &[u8], tell: &mut dyn FnMut(Event)) -> Result<(), Broken> {
        let end = start + data.len() as u64;
        let mut place = start;
        while let Some((lane, sample)) = self.first().filter(|(_, sample)| sample.place < end) {
            check(&sample, place, end)?;
            lane.pop();
            let from = (sample.place - start) as usize;
            tell(Event::Frame(lane.frame(&sample, &data[from..from + sample.size as usize])?));
            place = sample.place + u64::from(sample.size);
        }
        Ok(())
    }

    /// Reads what a file has.
    fn start(&mut self, bytes: &[u8], tell: &mut dyn FnMut(Event)) -> Result<(), Broken> {
        let mut film = Fields(need(bytes, b"mvhd")?);
        let (version, _) = film.version()?;
        film.take(if version > 0 { 16 } else { 8 })?;
        let scale = film.long()?;
        let mut length = known(film.wide(version)?, version);
        let extension = find(bytes, b"mvex")?;
        if self.is_strict && extension.is_none() {
            return broken("a film from a script has to come in fragments");
        }
        let mut usual = Vec::new();
        for part in Boxes(extension.unwrap_or_default()) {
            let (kind, content) = part?;
            let mut fields = Fields(content);
            match &kind {
                b"mehd" => {
                    let (version, _) = fields.version()?;
                    length = known(fields.wide(version)?, version);
                }
                b"trex" => {
                    fields.version()?;
                    let number = fields.long()?;
                    let [look, duration, size, flags] =
                        [fields.long()?, fields.long()?, fields.long()?, fields.long()?];
                    usual.push((number, Usual { look, duration, size, flags }));
                }
                _ => {}
            }
        }
        let mut lanes = Vec::new();
        let mut tracks = Vec::new();
        for part in Boxes(bytes).filter(|part| !matches!(part, Ok((kind, _)) if kind != b"trak")) {
            if tracks.len() >= MAX_TRACKS {
                return broken("there are too many tracks");
            }
            let mut lane = read_track(part?.1, scale, self.is_strict)?;
            if let Some((_, usual)) = usual.iter().find(|(number, _)| *number == lane.number) {
                lane.usual = *usual;
            }
            lane.look_up();
            tracks.extend(lane.tracks.first().cloned());
            // Nobody asks for the frames of others.
            if tracks.last().is_some_and(|track| track.codec != Codec::Unknown) {
                lanes.push(lane);
            }
        }
        self.lanes = lanes;
        self.has_started = true;
        let duration = length.filter(|_| scale > 0).map(|length| nanos(ticks(length), scale));
        tell(Event::Start(Start { duration, tracks }));
        Ok(())
    }

    /// Reads where the frames of a fragment are.
    fn read_fragment(&mut self, bytes: &[u8]) -> Result<(), Broken> {
        if !self.has_started {
            return broken("frames come before what they are");
        }
        if self.is_strict && self.lanes.iter().any(|lane| !lane.fragment.is_empty()) {
            return broken("frames of a fragment are missing");
        }
        self.lanes.iter_mut().for_each(|lane| lane.fragment.clear());
        let mut count = 0;
        // Where the data of the last track ended.
        let mut end = self.place;
        for part in Boxes(bytes) {
            let (kind, content) = part?;
            if kind != *b"traf" {
                continue;
            }
            let mut fields = Fields(need(content, b"tfhd")?);
            let (_, flags) = fields.version()?;
            let number = fields.long()?;
            let Some(lane) = self.lanes.iter_mut().find(|lane| lane.number == number) else { continue };
            let mut usual = lane.usual;
            let base = match flags {
                _ if flags & 1 != 0 => fields.number(8)?,
                // From the start of the fragment.
                _ if flags & 0x2_0000 != 0 => self.place,
                _ => end,
            };
            for (flag, field) in [
                (2, &mut usual.look),
                (8, &mut usual.duration),
                (0x10, &mut usual.size),
                (0x20, &mut usual.flags),
            ] {
                if flags & flag != 0 {
                    *field = fields.long()?;
                }
            }
            if let Some(content) = find(content, b"tfdt")? {
                let mut fields = Fields(content);
                let (version, _) = fields.version()?;
                lane.order = ticks(fields.wide(version)?);
            }
            end = base;
            for part in Boxes(content) {
                let (kind, content) = part?;
                if kind == *b"trun" {
                    end = read_run(lane, content, &usual, base, end, &mut count)?;
                }
            }
        }
        Ok(())
    }
}

/// Whether a frame is where it can be.
fn check(sample: &Sample, place: u64, end: u64) -> Result<(), Broken> {
    if sample.size > MAX_FRAME {
        return broken("a frame is too long");
    }
    if sample.place < place || sample.place.saturating_add(sample.size.into()) > end {
        return broken("a frame is not where it can be");
    }
    Ok(())
}

/// A length, unless that says that it is not known.
fn known(length: u64, version: u8) -> Option<u64> {
    let unknown = if version > 0 { u64::MAX } else { u32::MAX.into() };
    (length != 0 && length != unknown).then_some(length)
}

/// Reads frames that are next to each other, and returns where they end.
fn read_run(
    lane: &mut Lane,
    bytes: &[u8],
    usual: &Usual,
    base: u64,
    end: u64,
    all: &mut usize,
) -> Result<u64, Broken> {
    let mut fields = Fields(bytes);
    let (_, flags) = fields.version()?;
    let count = fields.long()? as usize;
    *all = all.saturating_add(count);
    if *all > MAX_FRAGMENT {
        return broken("a fragment has too many frames");
    }
    let mut place = end;
    if flags & 1 != 0 {
        place = base.saturating_add_signed((fields.long()? as i32).into());
    }
    let first = if flags & 4 != 0 { Some(fields.long()?) } else { None };
    for index in 0..count {
        let mut or = |flag: u32, usual: u32| if flags & flag != 0 { fields.long() } else { Ok(usual) };
        let (duration, size) = (or(0x100, usual.duration)?, or(0x200, usual.size)?);
        let own = or(0x400, first.filter(|_| index == 0).unwrap_or(usual.flags))?;
        let later = or(0x800, 0)? as i32;
        if size > 0 {
            lane.fragment.push_back(Sample {
                place,
                size,
                look: usual.look.saturating_sub(1) as usize,
                order: lane.order,
                later,
                duration,
                is_key: own & Usual::NOT_KEY == 0,
            });
        }
        place = place.saturating_add(size.into());
        lane.order = lane.order.saturating_add(duration.into());
    }
    Ok(place)
}

fn read_track(bytes: &[u8], film: u32, is_strict: bool) -> Result<Lane, Broken> {
    let mut fields = Fields(need(bytes, b"tkhd")?);
    let (version, _) = fields.version()?;
    fields.take(if version > 0 { 16 } else { 8 })?;
    let number = fields.long()?;
    // How long it is, layers, how loud it is, and how it is turned.
    fields.take(4 + if version > 0 { 8 } else { 4 } + 16 + 36)?;
    let shown = [fields.long()? >> 16, fields.long()? >> 16];

    let media = need(bytes, b"mdia")?;
    let mut fields = Fields(need(media, b"mdhd")?);
    let (version, _) = fields.version()?;
    fields.take(if version > 0 { 16 } else { 8 })?;
    let scale = fields.long()?;
    if scale == 0 {
        return broken("time stands still");
    }
    fields.wide(version)?;
    let language = fields.short()?;
    let letter = |shift: u16| char::from((language >> shift & 31) as u8 + 0x60);
    let language: String = [10, 5, 0].map(letter).into_iter().collect();
    let mut fields = Fields(need(media, b"hdlr")?);
    fields.take(8)?;
    let kind: Kind = fields.take(4)?.try_into().unwrap_or_default();

    let (mut before, mut from) = (0, None);
    if let Some(list) = find(bytes, b"edts")?.map(|edits| find(edits, b"elst")).transpose()?.flatten() {
        let mut fields = Fields(list);
        let (version, _) = fields.version()?;
        for _ in 0..fields.long()? {
            let length = fields.wide(version)?;
            let start = fields.wide(version)?;
            fields.take(4)?;
            // The first part that shows something counts, and how long nothing
            // is there before it.
            let is_empty = start == if version > 0 { u64::MAX } else { u32::MAX.into() };
            if !is_empty {
                from = Some(ticks(start));
                break;
            }
            let wait = u128::from(length) * u128::from(scale) / u128::from(film.max(1));
            before = i64::try_from(wait).unwrap_or(i64::MAX).saturating_add(before);
        }
    }

    let table = need(need(media, b"minf")?, b"stbl")?;
    let mut fields = Fields(need(table, b"stsd")?);
    fields.take(8)?;
    let mut tracks = Vec::new();
    let mut shift = before;
    for part in Boxes(fields.0).take(MAX_TRACKS) {
        let (entry, content) = part?;
        let mut track = Track { number: number.into(), language: language.clone(), ..Track::default() };
        match &kind {
            b"vide" => read_film(&mut track, &entry, content, shown)?,
            b"soun" => {
                read_sound(&mut track, &entry, content)?;
                // What is only there for the decoder.
                if let Some(from) = from.map(|from| nanos(from, scale)).filter(|from| *from <= SECOND) {
                    track.delay = from;
                }
            }
            _ => {}
        }
        tracks.push(Arc::new(track));
    }
    if tracks.is_empty() {
        tracks.push(Arc::default());
    }
    let is_heard_later = kind == *b"soun" && from.is_some_and(|from| nanos(from, scale) <= SECOND);
    if !is_heard_later {
        shift = shift.saturating_sub(from.unwrap_or(0));
    }
    let is_known = tracks[0].codec != Codec::Unknown;
    let table = if is_known && !is_strict { Some(Table::new(table)?) } else { None };
    Ok(Lane {
        number,
        tracks,
        scale,
        shift,
        usual: Usual::default(),
        order: 0,
        table,
        next: None,
        fragment: VecDeque::new(),
    })
}

fn read_film(track: &mut Track, entry: &Kind, bytes: &[u8], shown: [u32; 2]) -> Result<(), Broken> {
    let mut fields = Fields(bytes);
    fields.take(24)?;
    let size = [fields.short()?.into(), fields.short()?.into()];
    fields.take(50)?;
    let shown = if shown.contains(&0) { size } else { shown };
    track.kind = Use::Pictures(Look { size, crop: [0; 2], shown });
    let (codec, private) = match entry {
        b"vp08" => (Codec::Vp8, None),
        b"vp09" => (Codec::Vp9, None),
        b"av01" => (Codec::Av1, find(fields.0, b"av1C")?),
        b"avc1" | b"avc3" => (Codec::H264, find(fields.0, b"avcC")?),
        _ => (Codec::Unknown, None),
    };
    track.codec = codec;
    track.private = private.unwrap_or_default().into();
    Ok(())
}

fn read_sound(track: &mut Track, entry: &Kind, bytes: &[u8]) -> Result<(), Broken> {
    let mut fields = Fields(bytes);
    fields.take(8)?;
    let version = fields.short()?;
    fields.take(6)?;
    let channels = fields.short()?;
    fields.take(6)?;
    let rate = fields.long()? >> 16;
    // QuickTime says more.
    fields.take(if version == 1 { 16 } else { 0 })?;
    track.kind = Use::Sound { rate, channels: channels.into() };
    match entry {
        b"Opus" => {
            let mut opus = Fields(need(fields.0, b"dOps")?);
            opus.byte()?;
            let (channels, delay) = (opus.byte()?, opus.short()?);
            let (rate, gain) = (opus.long()?, opus.short()?);
            // The same as in other files, but with the low bytes first:
            // <https://www.rfc-editor.org/rfc/rfc7845#section-5.1>
            let mut private = b"OpusHead\x01".to_vec();
            private.push(channels);
            private.extend(delay.to_le_bytes());
            private.extend(rate.to_le_bytes());
            private.extend(gain.to_le_bytes());
            private.extend(opus.0);
            track.codec = Codec::Opus;
            track.private = private.into();
            track.delay = nanos(delay.into(), 48_000);
            track.preroll = SECOND * 8 / 100;
        }
        b".mp3" => track.codec = Codec::Mp3,
        b"mp4a" => {
            if let Some(content) = find(fields.0, b"esds")? {
                let (codec, private) = read_descriptor(content)?;
                track.codec = codec;
                track.private = private.into();
            }
        }
        _ => {}
    }
    if track.codec == Codec::Mp3 {
        track.preroll = SECOND / 4;
    }
    Ok(())
}

/// What sound of MPEG is, and what its decoder needs: ISO/IEC 14496-1, 7.2.6.
fn read_descriptor(bytes: &[u8]) -> Result<(Codec, &[u8]), Broken> {
    fn part<'a>(fields: &mut Fields<'a>, wanted: u8) -> Result<Fields<'a>, Broken> {
        loop {
            let (tag, mut length) = (fields.byte()?, 0);
            for _ in 0..4 {
                let byte = fields.byte()?;
                length = length << 7 | usize::from(byte & 0x7F);
                if byte < 0x80 {
                    break;
                }
            }
            let content = fields.take(length)?;
            if tag == wanted {
                return Ok(Fields(content));
            }
        }
    }
    let mut fields = Fields(bytes);
    fields.version()?;
    let mut stream = part(&mut fields, 3)?;
    stream.take(2)?;
    let flags = stream.byte()?;
    stream.take(if flags & 0x80 != 0 { 2 } else { 0 })?;
    if flags & 0x40 != 0 {
        let length = stream.byte()?;
        stream.take(length.into())?;
    }
    stream.take(if flags & 0x20 != 0 { 2 } else { 0 })?;
    let mut config = part(&mut stream, 4)?;
    let kind = config.byte()?;
    config.take(12)?;
    match kind {
        0x69 | 0x6B => Ok((Codec::Mp3, &[])),
        0x40 | 0x67 => Ok((Codec::Aac, part(&mut config, 5)?.0)),
        _ => Ok((Codec::Unknown, &[])),
    }
}

impl Format for Reader {
    fn push(&mut self, bytes: &[u8], tell: &mut dyn FnMut(Event)) -> Result<(), Broken> {
        self.push(bytes, tell)
    }

    fn finish(&mut self, _: &mut dyn FnMut(Event)) {
        self.finish();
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
        self.find(time).map(Go::Place)
    }

    fn restart(&mut self) -> u64 {
        self.jump(0);
        0
    }

    fn begins(&self, track: u64) -> Option<Nanos> {
        Some(self.begins(track).unwrap_or(0))
    }

    fn is_over(&self, track: u64) -> bool {
        self.is_over(track)
    }

    fn has_passed(&self) -> bool {
        self.has_passed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(kind: &[u8; 4], content: &[&[u8]]) -> Vec<u8> {
        let content = content.concat();
        [&(content.len() as u32 + 8).to_be_bytes(), &kind[..], &content].concat()
    }

    fn longs(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|value| value.to_be_bytes()).collect()
    }

    /// A film with a thousand ticks a second. `lists` say where its frames are.
    fn start(lists: &[u8], more: &[u8]) -> Vec<u8> {
        let mut entry = vec![0; 78];
        (entry[25], entry[27]) = (64, 48);
        let looks = part(b"stsd", &[&longs(&[0, 1]), &part(b"vp09", &[&entry])]);
        let media = part(
            b"mdia",
            &[
                &part(b"mdhd", &[&longs(&[0, 0, 0, 1000, 0, 0x55C4_0000])]),
                &part(b"hdlr", &[&longs(&[0, 0]), b"vide", &[0; 12]]),
                &part(b"minf", &[&part(b"stbl", &[&looks, lists])]),
            ],
        );
        let mut place = longs(&[0, 0, 0, 7, 0, 0]);
        place.extend([0; 52]);
        place.extend(longs(&[128 << 16, 48 << 16]));
        let edit = part(b"edts", &[&part(b"elst", &[&longs(&[0, 1, 0, 20, 0x1_0000])])]);
        let track = part(b"trak", &[&part(b"tkhd", &[&place]), &edit, &media]);
        part(b"moov", &[&part(b"mvhd", &[&longs(&[0, 0, 0, 500, 40])]), &track, more])
    }

    fn lists(place: u32) -> Vec<u8> {
        [
            part(b"stts", &[&longs(&[0, 1, 4, 20])]),
            part(b"ctts", &[&longs(&[0, 2, 1, 40, 3, 20])]),
            part(b"stss", &[&longs(&[0, 1, 1])]),
            part(b"stsz", &[&longs(&[0, 0, 4, 1, 2, 3, 1])]),
            part(b"stsc", &[&longs(&[0, 2, 1, 3, 1, 2, 1, 1])]),
            part(b"stco", &[&longs(&[0, 2, place, place + 8])]),
        ]
        .concat()
    }

    fn fragment(more: &[u8]) -> Vec<u8> {
        let make = |offset| {
            let run = longs(&[0x0000_0205, 2, offset, 0, 2, 3]);
            let track = [
                part(b"tfhd", &[&longs(&[0x2_0028, 7, 20, 0x1_0000])]),
                part(b"tfdt", &[&longs(&[0x0100_0000, 0, 1020])]),
                part(b"trun", &[&run]),
            ];
            part(b"moof", &[&part(b"traf", &[&track.concat()])])
        };
        let length = make(0).len() as u32;
        [make(length + 8), part(b"mdat", &[b"aabbb", more])].concat()
    }

    fn streamed() -> Vec<u8> {
        start(&[], &part(b"mvex", &[&part(b"trex", &[&longs(&[0, 7, 1, 0, 0, 0])])]))
    }

    /// Reads something in pieces, and says when each frame is and what is in it.
    fn frames(mut reader: Reader, file: &[u8], piece: usize) -> Result<Vec<(i64, String, bool)>, Broken> {
        let mut found = Vec::new();
        for piece in file.chunks(piece) {
            reader.push(piece, &mut |event| {
                if let Event::Frame(frame) = event {
                    assert_eq!(frame.duration, SECOND / 50);
                    let data = String::from_utf8_lossy(&frame.data).into_owned();
                    found.push((frame.time * 1000 / SECOND, data, frame.is_key));
                }
            })?;
        }
        Ok(found)
    }

    #[test]
    fn frames_are_found_wherever_the_list_is() {
        let data = part(b"mdat", &[b"abbccc--d"]);
        let length = start(&lists(0), &[]).len() as u32;
        let first = [start(&lists(length + 8), &[]), data.clone()].concat();
        let last = [data, start(&lists(8), &[])].concat();
        let expected = [(20, "a", true), (20, "bb", false), (40, "ccc", false), (60, "d", false)];
        let expected = expected.map(|(time, data, is_key)| (time, data.to_owned(), is_key));
        for file in [first, last] {
            for piece in [1, 7, file.len()] {
                assert_eq!(frames(Reader::default(), &file, piece).unwrap(), expected);
            }
        }
    }

    #[test]
    fn it_says_what_is_in_it() {
        let mut found = None;
        let mut keep = |event| {
            if let Event::Start(start) = event {
                found = Some(start);
            }
        };
        Reader::default().push(&start(&lists(0), &[]), &mut keep).unwrap();
        let found = found.unwrap();
        assert_eq!(found.duration, Some(SECOND * 40 / 500));
        let track = &found.tracks[0];
        assert_eq!((track.number, track.codec, &*track.language), (7, Codec::Vp9, "und"));
        assert_eq!(track.kind, Use::Pictures(Look { size: [64, 48], crop: [0; 2], shown: [128, 48] }));
    }

    #[test]
    fn fragments_come_from_scripts() {
        let stream = [streamed(), fragment(&[]), fragment(b"more")].concat();
        let once = [(1000, "aa".to_owned(), true), (1020, "bbb".to_owned(), false)];
        for piece in [1, 5, stream.len()] {
            let found = frames(Reader::strict(), &stream, piece).unwrap();
            assert_eq!(found, [once.clone(), once.clone()].concat());
        }
        let mut reader = Reader::strict();
        assert!(reader.push(&stream[..stream.len() - 1], &mut |_| {}).is_ok() && reader.is_inside());
        assert!(reader.push(&stream[stream.len() - 1..], &mut |_| {}).is_ok() && !reader.is_inside());
        // Whole files do not, and nothing comes before it is known what it is.
        assert!(frames(Reader::strict(), &start(&lists(0), &[]), 99).is_err());
        assert!(frames(Reader::strict(), &fragment(&[]), 99).is_err());
    }

    #[test]
    fn sound_has_what_its_decoder_needs() {
        let config = [4, 17, 0x40, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5, 2, 0x12, 0x10];
        let bytes = [&[0, 0, 0, 0, 3, 0x80, 0x80, 22, 0, 1, 0][..], &config].concat();
        assert_eq!(read_descriptor(&bytes), Ok((Codec::Aac, &[0x12, 0x10][..])));
        assert!(read_descriptor(&bytes[..20]).is_err());
        let opus = [0, 2, 1, 56, 0, 0, 0xBB, 0x80, 0, 0, 0];
        let entry = [&[0; 28][..], &part(b"dOps", &[&opus])].concat();
        let mut track = Track::default();
        read_sound(&mut track, b"Opus", &entry).unwrap();
        assert_eq!(*track.private, *b"OpusHead\x01\x02\x38\x01\x80\xBB\0\0\0\0\0");
        assert_eq!(track.delay, 6_500_000);
    }

    /// Numbers that ask for much are refused or cost nothing.
    #[test]
    fn broken_files_do_no_harm() {
        let huge = [
            part(b"stts", &[&longs(&[0, 1, u32::MAX, u32::MAX])]),
            part(b"stsz", &[&longs(&[0, 1, u32::MAX])]),
            part(b"stsc", &[&longs(&[0, 1, 1, u32::MAX, 1])]),
            part(b"stco", &[&longs(&[0, 1, 0])]),
        ];
        let file = [start(&huge.concat(), &[]), part(b"mdat", &[&[0; 64]])].concat();
        assert!(frames(Reader::default(), &file, file.len()).is_err());
        let run = part(b"trun", &[&longs(&[0, u32::MAX])]);
        let track = part(b"traf", &[&part(b"tfhd", &[&longs(&[0, 7])]), &run]);
        let many = [streamed(), part(b"moof", &[&track])].concat();
        assert!(frames(Reader::strict(), &many, many.len()).is_err());

        let length = start(&lists(0), &[]).len() as u32;
        let whole = [start(&lists(length + 8), &[]), part(b"mdat", &[b"abbccc--d"])].concat();
        let stream = [streamed(), fragment(&[])].concat();
        let late = [part(b"mdat", &[b"abbccc--d"]), start(&lists(8), &[])].concat();
        for file in [whole, stream, late] {
            for at in 0..file.len() {
                for value in [0, 1, 0x7F, 0xFF] {
                    let mut file = file.clone();
                    file[at] = value;
                    for mut reader in [Reader::default(), Reader::strict()] {
                        let _ = reader.push(&file, &mut |_| {});
                        reader.finish();
                    }
                }
            }
        }
    }
}
