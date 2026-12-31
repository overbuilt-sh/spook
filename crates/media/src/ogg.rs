//! Reads Ogg files with one stream of Vorbis or Opus:
//! <https://www.rfc-editor.org/rfc/rfc3533>,
//! <https://xiph.org/vorbis/doc/Vorbis_I_spec.html#x1-132000A> and
//! <https://www.rfc-editor.org/rfc/rfc7845>.
//!
//! A page says which moment its last whole packet ends at, and packets say how
//! long they are. All times are counted back from the end of their page, so they
//! are the same after a jump. There is no index: jumps guess a place, look at the
//! page there, and guess again if it is too far off.
//!
//! Files where several streams follow each other are refused.

use crate::codec::{MAX_CHANNELS, RATES, vorbis_modes};
use crate::reader::{FAR, Format, Go};
use crate::webm::{Event, Start};
use crate::{Broken, Codec, Coded, Nanos, SECOND, Track, Use};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The bytes of a page before the lengths in it, and of the largest page.
const HEAD: usize = 27;
const MAX_PAGE: usize = HEAD + 255 + 255 * 255;
/// The longest packet with sound, or with the code books of Vorbis.
const MAX_PACKET: usize = 1 << 20;
/// The longest comments, which can have pictures in them. They are not kept.
const MAX_COMMENTS: usize = 16 << 20;
/// How much of the end is read to find out how long the file is. More than two
/// pages, so that a whole one is in it.
const TAIL: u64 = if cfg!(test) { 1000 } else { 128 << 10 };
/// How much sound has to be there to guess how long the file is.
const SAMPLE: u64 = if cfg!(test) { 300 } else { 32 << 10 };
/// How far before the guessed place a jump goes, as pages begin anywhere.
const MARGIN: u64 = if cfg!(test) { 100 } else { 32 << 10 };
/// How far apart remembered pages are.
const STEP: u64 = if cfg!(test) { 200 } else { 64 << 10 };
/// How many packets wait until it is known how long the file is.
const MAX_HELD: usize = 1 << 14;
/// How often a jump guesses.
const MAX_TRIES: u32 = 24;
/// How many places can look like a page and be none, until it gives up.
const MAX_MISSES: usize = 256;
/// No time is further from the start than this.
const MAX_TIME: i128 = 1 << 60;

const GOES_ON: u8 = 1;
const BEGINS: u8 = 2;
const ENDS: u8 = 4;

const WRONG: Broken = Broken("a page of Ogg is broken");
const BAD_HEAD: Broken = Broken("the start of Ogg is broken");
const CHAINED: Broken = Broken("Ogg with several streams after each other is not supported");
const EMPTY: Broken = Broken("there is no sound in it");

/// A part of a packet, and whether the packet ends with it.
type Piece<'a> = (&'a [u8], bool);

/// <https://www.rfc-editor.org/rfc/rfc3533#section-6>
struct Page<'a> {
    flags: u8,
    /// Where the last packet ends that ends in it.
    granule: i64,
    serial: u32,
    number: u32,
    lengths: &'a [u8],
    body: &'a [u8],
}

const fn sums() -> [u32; 256] {
    let mut table = [0; 256];
    let mut at = 0;
    while at < 256 {
        let (mut sum, mut bit) = ((at as u32) << 24, 0);
        while bit < 8 {
            sum = sum << 1 ^ if sum >> 31 == 1 { 0x04C1_1DB7 } else { 0 };
            bit += 1;
        }
        table[at] = sum;
        at += 1;
    }
    table
}

static SUMS: [u32; 256] = sums();

/// The checksum of a page, which counts itself as zero.
fn checksum(page: &[u8]) -> u32 {
    let add = |sum: u32, byte: u8| sum << 8 ^ SUMS[usize::from((sum >> 24) as u8 ^ byte)];
    let bytes = page.iter().enumerate();
    bytes.fold(0, |sum, (at, byte)| add(sum, if (22..26).contains(&at) { 0 } else { *byte }))
}

impl<'a> Page<'a> {
    /// The page that starts here. `None` if more of it has to come.
    fn read(bytes: &'a [u8]) -> Result<Option<Self>, Broken> {
        if !bytes.starts_with(&b"OggS"[..bytes.len().min(4)]) {
            return Err(WRONG);
        }
        let Some(head) = bytes.first_chunk::<HEAD>() else { return Ok(None) };
        if head[4] != 0 || head[5] > GOES_ON | BEGINS | ENDS {
            return Err(WRONG);
        }
        let start = HEAD + usize::from(head[26]);
        let Some(lengths) = bytes.get(HEAD..start) else { return Ok(None) };
        let end = start + lengths.iter().map(|length| usize::from(*length)).sum::<usize>();
        let Some(body) = bytes.get(start..end) else { return Ok(None) };
        let long = |at: usize| u32::from_le_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
        if long(22) != checksum(&bytes[..end]) {
            return Err(Broken("the checksum of a page of Ogg is wrong"));
        }
        let granule = u64::from(long(6)) | u64::from(long(10)) << 32;
        Ok(Some(Self {
            flags: head[5],
            granule: granule as i64,
            serial: long(14),
            number: long(18),
            lengths,
            body,
        }))
    }

    fn size(&self) -> usize {
        HEAD + self.lengths.len() + self.body.len()
    }

    fn is(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }

    /// The parts of packets in it, and whether each of them is the last one of
    /// its packet.
    fn pieces(&self) -> Vec<Piece<'a>> {
        let mut rest = self.body;
        let mut pieces = Vec::new();
        for lengths in self.lengths.split_inclusive(|length| *length < 255) {
            let size = lengths.iter().map(|length| usize::from(*length)).sum::<usize>().min(rest.len());
            let (piece, after) = rest.split_at(size);
            pieces.push((piece, lengths.last().is_some_and(|last| *last < 255)));
            rest = after;
        }
        pieces
    }
}

/// A packet that comes in pieces.
#[derive(Default)]
struct Packet {
    kept: Vec<u8>,
    size: usize,
    is_open: bool,
}

impl Packet {
    /// Adds a piece, and gives the packet with the last one. No more than `keep`
    /// bytes of it stay, and it fails with more than `most`.
    fn add(
        &mut self,
        (piece, is_whole): (&[u8], bool),
        [keep, most]: [usize; 2],
    ) -> Result<Option<Vec<u8>>, Broken> {
        self.size += piece.len();
        if self.size > most {
            return Err(Broken("a packet of Ogg is too large"));
        }
        let room = keep.saturating_sub(self.kept.len()).min(piece.len());
        self.kept.extend_from_slice(&piece[..room]);
        self.is_open = !is_whole;
        Ok(is_whole.then(|| std::mem::take(self).kept))
    }
}

/// What is in the packets.
enum Sound {
    Vorbis {
        /// The two sizes of blocks.
        sizes: [i64; 2],
        /// Whether each mode has long blocks.
        modes: Vec<bool>,
    },
    Opus,
}

/// A packet with the moments that it is heard, counted from the start of its page.
struct Heard {
    data: Vec<u8>,
    from: i64,
    until: i64,
    /// Whether these are known. The first packet of Vorbis after a jump is only
    /// there for the next one.
    is_known: bool,
}

/// What was known before a page, so that reading can go on from it.
#[derive(Clone, Copy)]
struct Mark {
    at: i64,
    before: Option<bool>,
}

/// A jump on its way.
struct Aim {
    time: Nanos,
    granule: i64,
    /// Places that are before and after it, each with the moment there.
    low: (i64, u64),
    high: Option<(i64, u64)>,
    tries: u32,
    /// Where it looks now, and where it found a page.
    from: u64,
    landed: u64,
    /// Whether there is nothing better.
    is_final: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Step {
    #[default]
    Heads,
    Sound,
    /// It looks for the last page.
    Tail,
    /// It looks for any page after a jump.
    Look,
    /// It has to go elsewhere, and leaves out what comes.
    Lost,
    /// The stream ended.
    After,
    /// What is left is no Ogg.
    Done,
}

#[derive(Default)]
pub struct Reader {
    length: Option<u64>,
    has_parts: bool,
    waiting: Vec<u8>,
    /// Where the next byte to read is.
    place: u64,
    skip: u64,
    step: Step,
    /// The number of the stream, and of one that only describes others:
    /// <https://wiki.xiph.org/Ogg_Skeleton_4>
    serial: Option<u32>,
    skeleton: Option<u32>,
    ident: Vec<u8>,
    /// How many of the first packets were read.
    heads: usize,
    packet: Packet,
    /// The number of the last page.
    number: Option<u32>,
    sound: Option<Sound>,
    rate: u32,
    track: Arc<Track>,
    /// How many moments decoders need before they are right.
    warm: i64,
    /// Where the first page with sound is.
    start: u64,
    /// Whether nothing was heard yet.
    is_first: bool,
    /// Whether a packet may go on that nobody has the start of.
    is_cut: bool,
    /// Where the last page ended, and whether the last block of Vorbis was long.
    at: Option<i64>,
    before: Option<bool>,
    /// The moment at which the time is zero.
    zero: i64,
    begins: Option<Nanos>,
    /// Where the file ends, once that is known.
    end: Option<i64>,
    /// Where what was read so far ends.
    last: i64,
    /// What to tell after the start of the file is told.
    held: Vec<Coded>,
    is_told: bool,
    marks: BTreeMap<u64, Mark>,
    aim: Option<Aim>,
    /// How much was read without finding a page, and what looked like one.
    scanned: usize,
    misses: usize,
    is_over: bool,
}

impl Reader {
    pub fn new(length: Option<u64>, has_parts: bool) -> Self {
        Self { length, has_parts, ..Self::default() }
    }

    fn is_opus(&self) -> bool {
        matches!(self.sound, Some(Sound::Opus))
    }

    fn is_at_end(&self) -> bool {
        self.length.is_some_and(|length| self.place >= length)
    }

    /// When a moment is.
    fn time(&self, granule: i64) -> Nanos {
        let moments = i128::from(granule) - i128::from(self.zero);
        let time = (moments * i128::from(SECOND)).div_euclid(i128::from(self.rate.max(1)));
        time.clamp(-MAX_TIME, MAX_TIME) as Nanos
    }

    fn read_on(&mut self, bytes: &[u8], tell: &mut dyn FnMut(Event)) -> Result<usize, Broken> {
        let mut read = 0;
        loop {
            let passed = self.skip.min((bytes.len() - read) as u64);
            self.skip -= passed;
            self.place = self.place.saturating_add(passed);
            read += passed as usize;
            let rest = &bytes[read..];
            if rest.is_empty() {
                return Ok(read);
            }
            if self.step == Step::After && !rest.starts_with(&b"OggS"[..rest.len().min(4)]) {
                self.step = Step::Done;
            }
            let size = match self.step {
                Step::Lost | Step::Done => rest.len(),
                Step::Tail | Step::Look => match self.look(rest)? {
                    Some(size) => size,
                    None => return Ok(read),
                },
                Step::Heads | Step::Sound | Step::After => {
                    let Some(page) = Page::read(rest)? else { return Ok(read) };
                    let after = self.place.saturating_add(page.size() as u64);
                    self.take(&page, after, tell)?;
                    page.size()
                }
            };
            self.place = self.place.saturating_add(size as u64);
            read += size;
        }
    }

    /// Looks for a page. Returns how much was passed, or `None` if more has to
    /// come.
    fn look(&mut self, bytes: &[u8]) -> Result<Option<usize>, Broken> {
        let is_end = self.length.is_some_and(|length| self.place + bytes.len() as u64 >= length);
        match Page::read(bytes) {
            Ok(Some(page)) => {
                self.scanned = 0;
                if self.skeleton == Some(page.serial) {
                    return Ok(Some(page.size()));
                }
                if self.serial != Some(page.serial) {
                    return Err(CHAINED);
                }
                if self.step == Step::Tail {
                    if page.granule >= 0 {
                        self.end = Some(page.granule);
                    }
                    return Ok(Some(page.size()));
                }
                if let Some(aim) = &mut self.aim {
                    aim.landed = self.place;
                }
                self.step = Step::Sound;
                Ok(Some(0))
            }
            Ok(None) if !is_end => Ok(None),
            _ => {
                self.misses += usize::from(bytes.starts_with(b"OggS"));
                let next = bytes[1..].iter().position(|byte| *byte == b'O').map_or(bytes.len(), |at| at + 1);
                self.scanned += next;
                if self.misses > MAX_MISSES || self.step == Step::Look && self.scanned > 2 * MAX_PAGE {
                    return Err(Broken("there are no pages of Ogg where they should be"));
                }
                Ok(Some(next))
            }
        }
    }

    fn take(&mut self, page: &Page, after: u64, tell: &mut dyn FnMut(Event)) -> Result<(), Broken> {
        if self.skeleton == Some(page.serial) {
            return if page.is(BEGINS) { Err(BAD_HEAD) } else { Ok(()) };
        }
        match self.step {
            Step::Heads => self.read_head(page, after),
            Step::After => Err(CHAINED),
            _ => self.hear(page, after, tell),
        }
    }

    /// The pieces in a page that follows the last one, and whether a packet ended
    /// in it that was left out.
    fn follow<'a>(&mut self, page: &Page<'a>) -> Result<(Vec<Piece<'a>>, bool), Broken> {
        if self.number.is_some_and(|last| page.number != last.wrapping_add(1)) {
            return Err(Broken("a page of Ogg is missing"));
        }
        self.number = Some(page.number);
        let mut pieces = page.pieces();
        let is_cut = std::mem::take(&mut self.is_cut);
        if page.is(GOES_ON) == self.packet.is_open {
            return Ok((pieces, false));
        }
        if !is_cut || self.packet.is_open {
            return Err(Broken("a packet of Ogg does not go on"));
        }
        if pieces.is_empty() {
            self.is_cut = true;
            return Ok((pieces, false));
        }
        let (_, has_ended) = pieces.remove(0);
        // It can be longer than a page.
        self.is_cut = !has_ended;
        Ok((pieces, has_ended))
    }

    fn read_head(&mut self, page: &Page, after: u64) -> Result<(), Broken> {
        if page.is(BEGINS) {
            // All streams begin before any of them goes on.
            if self.heads > 1 || self.packet.is_open {
                return Err(CHAINED);
            }
            let [(ident, true)] = page.pieces()[..] else { return Err(BAD_HEAD) };
            if page.is(GOES_ON) || page.is(ENDS) || self.serial == Some(page.serial) {
                return Err(BAD_HEAD);
            }
            if ident.starts_with(b"fishead\0") {
                return if self.skeleton.replace(page.serial).is_some() { Err(BAD_HEAD) } else { Ok(()) };
            }
            if !ident.starts_with(b"\x01vorbis") && !ident.starts_with(b"OpusHead") {
                return Err(Broken("no decoder knows what is in this Ogg"));
            }
            if self.serial.replace(page.serial).is_some() {
                return Err(Broken("Ogg with several streams at once is not supported"));
            }
            (self.ident, self.heads, self.number) = (ident.to_vec(), 1, Some(page.number));
            return Ok(());
        }
        if self.serial != Some(page.serial) {
            return Err(BAD_HEAD);
        }
        let names: &[&[u8]] =
            if self.ident.starts_with(b"Opus") { &[b"OpusTags"] } else { &[b"\x03vorbis", b"\x05vorbis"] };
        let mut setup = Vec::new();
        for piece in self.follow(page)?.0 {
            // Sound starts on a page of its own.
            let name = self.heads.checked_sub(1).and_then(|at| names.get(at)).ok_or(BAD_HEAD)?;
            let limits = if self.heads == 1 { [8, MAX_COMMENTS] } else { [MAX_PACKET; 2] };
            if let Some(packet) = self.packet.add(piece, limits)? {
                if !packet.starts_with(name) {
                    return Err(BAD_HEAD);
                }
                setup = packet;
                self.heads += 1;
            }
        }
        if page.is(ENDS) {
            return Err(EMPTY);
        }
        if self.heads > names.len() { self.begin(&setup, after) } else { Ok(()) }
    }

    /// All headers are there.
    fn begin(&mut self, setup: &[u8], after: u64) -> Result<(), Broken> {
        let (codec, channels, private, preroll);
        if self.ident.starts_with(b"OpusHead") {
            let head = fabric_opus::OpusHead::parse(&self.ident).map_err(|_| BAD_HEAD)?;
            // With others, nobody knows which speaker is which.
            if head.mapping_family > 1 {
                return Err(Broken("the speakers of this Opus are not known"));
            }
            // As much as RFC 7845 asks for (4.6), and one packet, which is no longer
            // than 120 ms.
            (self.rate, self.zero, preroll) = (48_000, head.pre_skip.into(), 3840);
            self.warm = 3840 + 5760;
            (codec, channels, private) = (Codec::Opus, head.channels, self.ident.clone());
            self.sound = Some(Sound::Opus);
        } else {
            let ident: &[u8; 30] = self.ident.as_slice().try_into().map_err(|_| BAD_HEAD)?;
            let sizes = [ident[28] & 15, ident[28] >> 4];
            if sizes.iter().any(|size| !(6..=13).contains(size)) || sizes[0] > sizes[1] || ident[11] == 0 {
                return Err(BAD_HEAD);
            }
            self.rate = u32::from_le_bytes([ident[12], ident[13], ident[14], ident[15]]);
            let modes = vorbis_modes(setup, ident[11]).ok_or(BAD_HEAD)?;
            let sizes = sizes.map(|size| 1i64 << size);
            // Each block is only right together with the one before it.
            preroll = sizes[1];
            self.warm = preroll.max(i64::from(self.rate) / 12) + sizes[1];
            // As in WebM. Nothing reads the comments.
            (codec, channels) = (Codec::Vorbis, ident[11]);
            private = [&[2, ident.len() as u8, 0][..], ident, setup].concat();
            self.sound = Some(Sound::Vorbis { sizes, modes });
        }
        if !RATES.contains(&self.rate) || usize::from(channels) > MAX_CHANNELS {
            return Err(Broken("nobody hears sound like this"));
        }
        self.track = Track {
            number: 1,
            codec,
            kind: Use::Sound { rate: self.rate, channels: channels.into() },
            private: private.into(),
            preroll: preroll * SECOND / i64::from(self.rate),
            ..Track::default()
        }
        .into();
        (self.start, self.is_first, self.step) = (after, true, Step::Sound);
        Ok(())
    }

    /// Finds out how long packets are, counted from the start of the first one.
    /// Returns that of all of them, too.
    fn measure(&mut self, packets: Vec<Vec<u8>>) -> Result<(Vec<Heard>, i64), Broken> {
        let mut heard = Vec::with_capacity(packets.len());
        let mut count = 0;
        for data in packets {
            // Nothing in it, or something that later versions may have.
            let Some(first) = data.first().copied() else { continue };
            let second = data.get(1).copied();
            let Some(Sound::Vorbis { sizes, modes }) = &self.sound else {
                // <https://www.rfc-editor.org/rfc/rfc6716#section-3.1>
                let frames = match first & 3 {
                    0 => 1,
                    1 | 2 => 2,
                    _ => i64::from(second.unwrap_or(0) & 0x3F),
                };
                let length = frames * fabric_opus::Toc::parse(first).frame_size as i64;
                if !(1..=5760).contains(&length) {
                    return Err(Broken("a packet of Opus is broken"));
                }
                heard.push(Heard { data, from: count, until: count + length, is_known: true });
                count += length;
                continue;
            };
            if first & 1 == 1 {
                continue;
            }
            // <https://xiph.org/vorbis/doc/Vorbis_I_spec.html#x1-620004.3.1>
            let bits = u32::from(first) | u32::from(second.unwrap_or(0)) << 8;
            let width = usize::BITS - (modes.len() - 1).leading_zeros();
            let mode = (bits >> 1) as usize & ((1 << width) - 1);
            let is_long = *modes.get(mode).ok_or(Broken("a packet of Vorbis is broken"))?;
            if second.is_none() && 1 + width + if is_long { 2 } else { 0 } > 8 {
                return Err(Broken("a packet of Vorbis is broken"));
            }
            let is_set = |at: u32| !is_long || bits >> (1 + width + at) & 1 == 1;
            let size = sizes[usize::from(is_long)];
            // Pages count to the middle of a block. Decoders give all up to where the
            // next one begins to matter.
            count += self.before.map_or(0, |before| (sizes[usize::from(before)] + size) / 4);
            let start = count - size / 2;
            let from = start + if is_set(0) { 0 } else { (size - sizes[0]) / 4 };
            let until = start + if is_set(1) { size / 2 } else { (3 * size - sizes[0]) / 4 };
            let is_known = self.is_first || self.before.is_some();
            heard.push(Heard { data, from, until: until.max(from), is_known });
            self.before = Some(is_long);
        }
        Ok((heard, count))
    }

    fn hear(&mut self, page: &Page, after: u64, tell: &mut dyn FnMut(Event)) -> Result<(), Broken> {
        if self.serial != Some(page.serial) || page.is(BEGINS) {
            return Err(CHAINED);
        }
        let is_far = |marks: &BTreeMap<u64, Mark>, place: u64| {
            marks.range(..=place).next_back().is_none_or(|(last, _)| place - last >= STEP)
        };
        if let Some(at) = self.at
            && !page.is(GOES_ON)
            && (self.is_opus() || self.before.is_some())
            && is_far(&self.marks, self.place)
        {
            self.marks.insert(self.place, Mark { at, before: self.before });
        }
        // The last page can end before its packets do, and only those before it tell
        // by how much.
        let is_last = page.is(ENDS);
        let is_blind = !self.is_first && (self.at.is_none() || !self.is_opus() && self.before.is_none());
        if is_last && is_blind {
            return self.be_late(page.granule);
        }
        let (pieces, mut has_end) = self.follow(page)?;
        let mut packets = Vec::new();
        for piece in pieces {
            packets.extend(self.packet.add(piece, [MAX_PACKET; 2])?);
        }
        has_end |= !packets.is_empty();
        if is_last && self.packet.is_open {
            return Err(Broken("a packet of Ogg does not go on"));
        }
        if has_end {
            let (heard, count) = self.measure(packets)?;
            self.place_all(heard, count, page.granule, is_last)?.into_iter().for_each(|frame| {
                if self.is_told { tell(Event::Frame(frame)) } else { self.held.push(frame) }
            });
        }
        if is_last {
            if self.is_first {
                return Err(EMPTY);
            }
            if self.step == Step::Sound {
                (self.step, self.is_over) = (Step::After, true);
            }
        }
        let is_long = self.length.is_some_and(|length| length.saturating_sub(after) > FAR.max(TAIL));
        if !self.is_told && !self.is_first && !self.is_over && self.has_parts && is_long {
            // The end tells how long it is. What came until now is read again then.
            self.held.clear();
            self.packet = Packet::default();
            self.skip = self.length.unwrap_or(0) - TAIL - after;
            (self.step, self.scanned, self.misses) = (Step::Tail, 0, 0);
        }
        Ok(())
    }

    /// Gives the packets of a page their times. `count` is how long they are, and
    /// `granule` where the page says that they end.
    fn place_all(
        &mut self,
        heard: Vec<Heard>,
        count: i64,
        granule: i64,
        is_last: bool,
    ) -> Result<Vec<Coded>, Broken> {
        const BACK: Broken = Broken("the times in this Ogg go back");
        let rate = i64::from(self.rate);
        if granule < 0 || i128::from(granule) * i128::from(SECOND) / i128::from(rate) > MAX_TIME {
            return Err(Broken("a time in this Ogg makes no sense"));
        }
        // Files that were made of others round times.
        let rounding = rate / 50;
        let start = match self.at {
            Some(last) if granule < last => return Err(BACK),
            Some(last) if granule < last + count && is_last => last,
            Some(last) if granule < last + count - rounding => return Err(BACK),
            // The first page can leave out some of its start, but if it is the last
            // one, too, it leaves out some of its end.
            None if self.is_first && is_last => (granule - count).max(0),
            None if self.is_first && self.is_opus() && granule < count - rounding => return Err(BACK),
            _ => granule - count,
        };
        self.at = Some(granule);
        if heard.is_empty() {
            return Ok(Vec::new());
        }
        if self.is_first {
            // Some are cut out of others, and do not begin at zero.
            self.zero += start.max(0);
            if is_last && granule <= self.zero {
                return Err(EMPTY);
            }
            self.begins = Some(self.time(start + heard[0].from));
            self.is_first = false;
        }
        let known = heard.iter().find(|packet| packet.is_known).map(|packet| start + packet.from);
        if let Some(known) = known
            && !self.arrive(known)?
        {
            return Ok(Vec::new());
        }
        let mut frames = Vec::with_capacity(heard.len());
        for packet in heard.into_iter().filter(|packet| packet.is_known) {
            let (from, whole) = (start + packet.from, start + packet.until);
            let until = if is_last { whole.min(granule) } else { whole };
            if is_last && from >= granule {
                break;
            }
            self.last = self.last.max(until);
            let time = self.time(from);
            frames.push(Coded {
                track: self.track.clone(),
                time,
                order: time,
                duration: self.time(until) - time,
                is_key: true,
                discard: self.time(whole) - self.time(until),
                run: 0,
                data: packet.data.into(),
            });
        }
        Ok(frames)
    }

    /// Whether a jump may end where sound is known from some moment on.
    fn arrive(&mut self, known: i64) -> Result<bool, Broken> {
        let Some(aim) = &mut self.aim else { return Ok(true) };
        if known > aim.granule && !aim.is_final {
            self.be_late(known)?;
            return Ok(false);
        }
        // Nobody wants to load much that is not needed.
        let is_early = aim.granule - known > i64::from(self.rate) * if cfg!(test) { 1 } else { 5 } / 2;
        if is_early && !aim.is_final && aim.landed > aim.low.1 {
            aim.low = (known, aim.landed);
            self.step = Step::Lost;
            return Ok(false);
        }
        self.aim = None;
        Ok(true)
    }

    /// A jump went too far.
    fn be_late(&mut self, at: i64) -> Result<(), Broken> {
        let aim = self.aim.as_mut().filter(|aim| !aim.is_final);
        let aim = aim.ok_or(Broken("the pages of this Ogg are not in order"))?;
        aim.high = Some((at.max(aim.granule), aim.from));
        self.step = Step::Lost;
        Ok(())
    }

    /// Reads on from some other place.
    fn go(&mut self, place: u64, step: Step) -> Go {
        self.waiting.clear();
        self.packet = Packet::default();
        (self.place, self.skip, self.step) = (place, 0, step);
        (self.number, self.at, self.before) = (None, None, None);
        (self.scanned, self.misses) = (0, 0);
        (self.is_cut, self.is_over) = (step == Step::Look, false);
        Go::Place(place)
    }

    /// Goes to a place where all is known that came before it. The first page
    /// with sound counts from zero again.
    fn go_back(&mut self, place: u64) -> Option<Go> {
        let mark = self.marks.get(&place).copied();
        if mark.is_none() && place != self.start {
            return None;
        }
        self.aim = None;
        let go = self.go(place, Step::Sound);
        if let Some(mark) = mark {
            (self.at, self.before) = (Some(mark.at), mark.before);
        } else {
            self.is_first = true;
            self.zero = match self.sound {
                Some(Sound::Opus) => u16::from_le_bytes([self.ident[10], self.ident[11]]).into(),
                _ => 0,
            };
        }
        Some(go)
    }

    /// Tells what there is, and what waited for that.
    fn start(&mut self, end: Option<i64>, tell: &mut dyn FnMut(Event)) {
        self.is_told = true;
        let duration = end.map(|end| self.time(end)).filter(|duration| *duration > 0);
        tell(Event::Start(Start { duration, tracks: vec![self.track.clone()] }));
        std::mem::take(&mut self.held).into_iter().for_each(|frame| tell(Event::Frame(frame)));
    }

    /// Tells what there is once enough is known.
    fn settle(&mut self, is_end: bool, tell: &mut dyn FnMut(Event)) {
        if self.is_told || self.sound.is_none() || self.is_first {
            return;
        }
        if self.step == Step::Tail {
            if is_end {
                self.start(self.end, tell);
                self.step = Step::Lost;
            }
            return;
        }
        if is_end || self.is_over {
            self.end = Some(self.last);
            return self.start(self.end, tell);
        }
        let Some(length) = self.length else { return self.start(None, tell) };
        let read = self.place - self.start;
        if !self.has_parts && read >= SAMPLE || self.held.len() >= MAX_HELD {
            // The player knows better at the end.
            let heard = i128::from(self.last - self.zero);
            let all = heard * i128::from(length.saturating_sub(self.start)) / i128::from(read);
            let end = i64::try_from(all + i128::from(self.zero)).ok();
            self.start(end, tell);
        }
    }
}

impl Format for Reader {
    fn push(&mut self, bytes: &[u8], tell: &mut dyn FnMut(Event)) -> Result<(), Broken> {
        // A whole Blob can arrive at once. No more than a page waits between calls.
        for part in bytes.chunks(64 << 10) {
            if self.waiting.is_empty() {
                let read = self.read_on(part, tell)?;
                self.waiting.extend_from_slice(&part[read..]);
            } else {
                let mut waiting = std::mem::take(&mut self.waiting);
                waiting.extend_from_slice(part);
                let read = self.read_on(&waiting, tell)?;
                waiting.drain(..read);
                self.waiting = waiting;
            }
            let is_end = self.is_at_end();
            if is_end && self.step == Step::Look {
                self.be_late(self.end.unwrap_or(self.last))?;
            }
            self.settle(is_end, tell);
        }
        Ok(())
    }

    fn finish(&mut self, tell: &mut dyn FnMut(Event)) {
        // A page that ends early is not heard.
        self.place = self.next_place();
        self.waiting.clear();
        self.skip = 0;
        if self.step == Step::Look {
            _ = self.be_late(self.end.unwrap_or(self.last));
        }
        self.settle(true, tell);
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
        self.begins?;
        let moments = i128::from(time) * i128::from(self.rate) / i128::from(SECOND);
        let granule = moments + i128::from(self.zero) - i128::from(self.warm);
        let end = self.end.unwrap_or(i64::MAX);
        let granule = granule.clamp(0, end.into()) as i64;
        let is_same = |aim: &Aim| aim.time == time && self.step == Step::Lost;
        let mut aim = self.aim.take().filter(is_same).unwrap_or_else(|| {
            let low = self.marks.iter().rev().find(|(_, mark)| mark.at <= granule);
            let high = self.marks.iter().find(|(_, mark)| mark.at > granule);
            let low = low.map_or((0, self.start), |(place, mark)| (mark.at, *place));
            let high = high.map(|(place, mark)| (mark.at, *place)).or(self.end.zip(self.length));
            Aim { time, granule, low, high, tries: 0, from: 0, landed: 0, is_final: false }
        });
        aim.tries += 1;
        let (at, from) = aim.low;
        let guess = aim.high.filter(|high| high.0 > at && high.1 > from + TAIL && aim.tries <= MAX_TRIES);
        let guess = guess.map(|(until, to)| {
            let all = to - from;
            // Even files are found at once. Others are halved after some tries.
            let share = u128::from(granule.abs_diff(at)) * u128::from(all) / u128::from(until.abs_diff(at));
            let share = if aim.tries > 6 { all / 2 } else { (share as u64).min(all) };
            from + share.saturating_sub(MARGIN)
        });
        match guess.filter(|guess| *guess > from) {
            Some(guess) => aim.from = guess,
            None => {
                if let Some(go) = self.go_back(from) {
                    return Some(go);
                }
                (aim.from, aim.is_final) = (from, true);
            }
        }
        let go = self.go(aim.from, Step::Look);
        self.aim = Some(aim);
        Some(go)
    }

    fn restart(&mut self) -> u64 {
        if self.sound.is_none() || self.go_back(self.start).is_none() {
            *self = Self::new(self.length, self.has_parts);
        }
        self.place
    }

    fn begins(&self, _: u64) -> Option<Nanos> {
        self.begins
    }

    fn is_over(&self, _: u64) -> bool {
        self.is_over
    }

    fn has_passed(&self) -> bool {
        self.step == Step::Lost
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Two seconds that beep from the first one on, for 200 ms. See
    /// `tests/README.md`.
    pub const VORBIS: &[u8] = include_bytes!("../tests/beep-vorbis.ogg");
    pub const OPUS: &[u8] = include_bytes!("../tests/beep-opus.ogg");

    type Read = Result<(Vec<Coded>, Option<Start>), Broken>;

    /// Reads from some place on, until it wants to go elsewhere.
    fn load(reader: &mut Reader, bytes: &[u8], piece: usize, mut place: usize) -> Read {
        let (mut frames, mut start) = (Vec::new(), None);
        let mut tell = |event| match event {
            Event::Frame(frame) => frames.push(frame),
            Event::Start(new) => assert!(start.replace(new).is_none(), "it starts twice"),
            _ => {}
        };
        loop {
            let end = bytes.len().min(place.saturating_add(piece));
            reader.push(&bytes[place..end], &mut tell)?;
            if reader.has_passed() {
                break;
            }
            place = bytes.len().min(reader.next_place() as usize);
            assert!(place >= end);
            if place > end {
                reader.pass();
            }
            if place == bytes.len() {
                reader.finish(&mut tell);
                break;
            }
        }
        Ok((frames, start))
    }

    fn all(bytes: &[u8]) -> Vec<Coded> {
        load(&mut Reader::new(None, false), bytes, usize::MAX, 0).unwrap().0
    }

    fn fails(bytes: &[u8]) -> bool {
        load(&mut Reader::new(None, false), bytes, usize::MAX, 0).is_err()
    }

    /// Jumps, as often as it takes.
    fn seek(reader: &mut Reader, bytes: &[u8], piece: usize, time: Nanos) -> Result<Vec<Coded>, Broken> {
        for _ in 0..12 {
            let Some(Go::Place(place)) = reader.find(time) else { panic!("it does not know") };
            assert!(place < bytes.len() as u64);
            let (frames, start) = load(reader, bytes, piece, place as usize)?;
            assert!(start.is_none());
            if !reader.has_passed() {
                return Ok(frames);
            }
            assert!(frames.is_empty());
        }
        panic!("it does not find {time}");
    }

    fn pages(mut bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut pages = Vec::new();
        while let Some(page) = Page::read(bytes).unwrap() {
            let (page, rest) = bytes.split_at(page.size());
            pages.push(page.to_vec());
            bytes = rest;
        }
        assert!(bytes.is_empty());
        pages
    }

    fn seal(page: &mut [u8]) {
        let sum = checksum(page);
        page[22..26].copy_from_slice(&sum.to_le_bytes());
    }

    /// A page of the same stream as another one.
    fn page(like: &[u8], flags: u8, granule: i64, lengths: &[u8], body: &[u8]) -> Vec<u8> {
        let mut page = b"OggS\0".to_vec();
        page.push(flags);
        page.extend(granule.to_le_bytes());
        page.extend(&like[14..18]);
        page.extend([0; 8]);
        page.push(lengths.len() as u8);
        page.extend(lengths);
        page.extend(body);
        seal(&mut page);
        page
    }

    /// Numbers all pages of the stream anew, and puts them together.
    fn join(pages: &[Vec<u8>]) -> Vec<u8> {
        let mut number = 0u32;
        let mut out = Vec::new();
        for page in pages {
            let mut page = page.clone();
            if page[14..18] == pages[pages.len() - 1][14..18] {
                page[18..22].copy_from_slice(&number.to_le_bytes());
                seal(&mut page);
                number += 1;
            }
            out.extend(page);
        }
        out
    }

    /// Pages with one large packet, of zeros after how it starts.
    fn large(like: &[u8], start: &[u8], size: usize) -> Vec<Vec<u8>> {
        let mut packet = start.to_vec();
        packet.resize(size, 0);
        let lengths: Vec<u8> =
            (0..=size / 255).map(|at| if at < size / 255 { 255 } else { (size % 255) as u8 }).collect();
        // The last page can have nothing but the end of it.
        let bodies = packet.chunks(255 * 255).chain([&[][..]]);
        let parts = lengths.chunks(255).zip(bodies).enumerate();
        parts.map(|(at, (lengths, body))| page(like, u8::from(at > 0), -1, lengths, body)).collect()
    }

    /// Two seconds of packets with 600 bytes each, with no more than some
    /// pieces of 255 bytes in each page.
    fn crossing(pieces: usize) -> Vec<u8> {
        let mut out = pages(OPUS)[..2].to_vec();
        // One frame of 20 ms, which nobody decodes.
        let packet = [&[0xF8u8][..], &[7; 599]].concat();
        let lengths = [255u8, 255, 90].repeat(100);
        let body = packet.repeat(100);
        let (mut at, mut ended, mut is_open) = (0, 0, false);
        for lengths in lengths.chunks(pieces) {
            let size = lengths.iter().map(|length| usize::from(*length)).sum::<usize>();
            let ends = lengths.iter().filter(|length| **length < 255).count() as i64;
            ended += ends;
            let granule = if ends > 0 { ended * 960 } else { -1 };
            let flags = u8::from(is_open) | if ended == 100 { ENDS } else { 0 };
            out.push(page(&out[0], flags, granule, lengths, &body[at..at + size]));
            (at, is_open) = (at + size, lengths.last() == Some(&255));
        }
        join(&out)
    }

    #[test]
    fn frames_are_the_same_however_they_come() {
        let crossing = crossing(4);
        for (bytes, count) in [(VORBIS, None), (OPUS, Some(101)), (&crossing, Some(100))] {
            let all = all(bytes);
            assert!(count.is_none_or(|count| count == all.len()), "{}", all.len());
            assert!(all.iter().all(|frame| frame.is_key && frame.track.number == 1));
            for piece in [1, 7, 1000] {
                assert_eq!(load(&mut Reader::new(None, false), bytes, piece, 0).unwrap().0, all);
            }
            let mut reader = crate::Reader::for_file(None);
            let mut frames = Vec::new();
            let mut tell = |event| {
                if let Event::Frame(frame) = event {
                    frames.push(frame);
                }
            };
            reader.push(bytes, &mut tell).unwrap();
            assert!(reader.is_over(1));
            assert_eq!(frames, all);
            assert!(crate::Reader::strict().push(bytes, &mut |_| ()).is_err());
        }
    }

    #[test]
    fn packets_are_as_long_as_they_say() {
        for (bytes, codec) in [(VORBIS, Codec::Vorbis), (OPUS, Codec::Opus)] {
            let all = all(bytes);
            let track = &all[0].track;
            assert_eq!(track.codec, codec);
            let mut decoder = crate::codec::sounds(track).unwrap();
            let (rate, channels) = decoder.shape();
            assert_eq!(track.kind, Use::Sound { rate, channels: channels as u32 });
            for (at, frame) in all.iter().enumerate() {
                let mut out = Vec::new();
                decoder.decode(&frame.data, &mut out).unwrap();
                // Vorbis needs two packets for the first sound.
                if at > 0 || codec == Codec::Opus {
                    let length = (out.len() / channels) as Nanos * SECOND / Nanos::from(rate);
                    let off = length - frame.duration - frame.discard;
                    assert!(off.abs() <= 2, "{codec:?} {at}: off by {off}");
                }
            }
        }
    }

    #[test]
    fn what_encoders_add_is_cut_off() {
        let all = all(OPUS);
        // 312 moments before the start, and 312 of the last packet.
        assert_eq!((all[0].time, all[0].duration), (-6_500_000, SECOND / 50));
        let last = all.last().unwrap();
        assert_eq!((last.time + last.duration, last.discard), (2 * SECOND, 13_500_000));

        // All sound in one page, which ends before its packets do.
        for (bytes, skipped) in [(VORBIS, 0), (OPUS, 312)] {
            let mut pages = pages(bytes);
            pages.truncate(3);
            pages[2][5] = ENDS;
            pages[2][6..14].copy_from_slice(&2205i64.to_le_bytes());
            let bytes = join(&pages);
            let (frames, start) =
                load(&mut Reader::new(Some(bytes.len() as u64), true), &bytes, 100, 0).unwrap();
            let last = frames.last().unwrap();
            let end = (2205 - skipped) * SECOND / 48_000;
            assert_eq!((last.time + last.duration, start.unwrap().duration), (end, Some(end)));
            assert!(last.discard > 0);
        }
    }

    #[test]
    fn the_end_tells_how_long_it_is() {
        let crossing = crossing(4);
        let cut = (2 * 48_000 - 312) * SECOND / 48_000;
        let vorbis = (96_336 - 128) * SECOND / 48_000;
        for (bytes, wanted) in [(VORBIS, vorbis), (OPUS, 2 * SECOND), (&crossing, cut)] {
            let length = bytes.len() as u64;
            let mut reader = Reader::new(Some(length), true);
            let (frames, start) = load(&mut reader, bytes, 100, 0).unwrap();
            assert!(frames.is_empty() && reader.has_passed());
            assert_eq!(start.unwrap().duration, Some(wanted));
            let last = all(bytes).pop().unwrap();
            assert_eq!(last.time + last.duration, wanted);
            // Without the end, it is a guess. Here silence is much smaller than the rest.
            let start = load(&mut Reader::new(Some(length), false), bytes, 100, 0).unwrap().1;
            let guess = start.unwrap().duration.unwrap();
            assert!((SECOND / 2..20 * SECOND).contains(&guess), "{guess}");
            let start = load(&mut Reader::new(None, false), bytes, 100, 0).unwrap().1;
            assert_eq!(start.unwrap().duration, None);
        }
    }

    #[test]
    fn jumps_give_the_same_frames() {
        let crossing = [1, 2, 4].map(crossing);
        for bytes in [VORBIS, OPUS].into_iter().chain(crossing.iter().map(|bytes| &**bytes)) {
            let all = all(bytes);
            for piece in [100, 997] {
                let mut used = Reader::new(Some(bytes.len() as u64), true);
                load(&mut used, bytes, piece, 0).unwrap();
                let times = [1900, 300, 1000, 1, 1999, 0, 700, 3000].map(|time| time * SECOND / 1000);
                for time in times.into_iter().chain([Nanos::MIN, Nanos::MAX]) {
                    // One that was nowhere yet, and one that remembers.
                    let mut new = Reader::new(Some(bytes.len() as u64), true);
                    load(&mut new, bytes, piece, 0).unwrap();
                    for reader in [&mut new, &mut used] {
                        let found = seek(reader, bytes, piece, time).unwrap();
                        assert_eq!(found, all[all.len() - found.len()..], "{time}");
                        let first = &found[0];
                        let early = time.saturating_sub(first.track.preroll);
                        assert!(first == &all[0] || first.time <= early, "{} for {time}", first.time);
                        assert!(reader.is_over(1));
                    }
                }
                let start = used.restart();
                assert_eq!(start, used.start);
                assert_eq!(load(&mut used, bytes, piece, start as usize).unwrap().0, all);
            }
        }
    }

    #[test]
    fn cut_files_play_as_far_as_they_go() {
        for bytes in [VORBIS, OPUS] {
            let whole = all(bytes);
            for cut in (0..bytes.len()).step_by(61) {
                let bytes = &bytes[..cut];
                let frames = all(bytes);
                assert_eq!(frames, whole[..frames.len()], "{cut}");
                if frames.is_empty() {
                    continue;
                }
                let mut reader = Reader::new(Some(cut as u64), true);
                let (_, start) = load(&mut reader, bytes, 100, 0).unwrap();
                // The end that tests read can be too short for a whole page.
                let end = frames.last().map_or(0, |last| last.time + last.duration);
                assert!(start.unwrap().duration.is_none_or(|duration| duration <= end + SECOND / 20));
                for time in [SECOND, 0] {
                    let found = seek(&mut reader, bytes, 100, time).unwrap();
                    assert_eq!(found, frames[frames.len() - found.len()..], "{cut}");
                }
            }
        }
    }

    #[test]
    fn broken_pages_are_refused() {
        type Change = fn(&mut Vec<Vec<u8>>);
        let changes: [(&str, Change); 13] = [
            ("a number", |pages| pages[4][18] += 1),
            ("a page less", |pages| drop(pages.remove(4))),
            ("a page twice", |pages| pages.insert(4, pages[4].clone())),
            ("another stream", |pages| pages[4][14] ^= 1),
            ("a time that goes back", |pages| pages[4][6..14].fill(0)),
            ("no time", |pages| pages[4][6..14].fill(0xFF)),
            ("a huge time", |pages| pages[4][6..14].copy_from_slice(&i64::MAX.to_le_bytes())),
            ("nothing that goes on", |pages| pages[4][5] |= GOES_ON),
            ("another start", |pages| pages[4][5] |= BEGINS),
            ("an early end", |pages| pages[4][5] |= ENDS),
            ("a version", |pages| pages[4][4] = 1),
            ("a flag", |pages| pages[4][5] |= 8),
            ("a packet that stays open", |pages| {
                let open = page(&pages[4], 0, -1, &[255], &[0; 255]);
                pages.insert(4, open);
                for (at, page) in pages.iter_mut().enumerate() {
                    page[18..22].copy_from_slice(&(at as u32).to_le_bytes());
                }
            }),
        ];
        for bytes in [VORBIS, OPUS] {
            for (name, change) in changes {
                let mut pages = pages(bytes);
                change(&mut pages);
                pages.iter_mut().for_each(|page| seal(page));
                assert!(fails(&pages.concat()), "{name}");
            }
            let mut broken = bytes.to_vec();
            *broken.last_mut().unwrap() ^= 1;
            assert!(fails(&broken));
            let mut pages = pages(bytes);
            pages.insert(4, b"nothing".to_vec());
            assert!(fails(&pages.concat()));
            // What comes after the end does not matter if it is no page.
            assert_eq!(all(&[bytes, b"nothing"].concat()), all(bytes));
        }
    }

    #[test]
    fn other_streams_are_refused() {
        for bytes in [VORBIS, OPUS] {
            // One stream after the other.
            assert!(fails(&bytes.repeat(2)));
            let mut other = pages(bytes);
            other.iter_mut().for_each(|page| {
                page[14] ^= 1;
                seal(page);
            });
            let chained = [bytes, &other.concat()].concat();
            assert!(fails(&chained));
            // If any part can be had, that is known before anything plays.
            let mut reader = Reader::new(Some(chained.len() as u64), true);
            let mut place = 0;
            let result = loop {
                let end = chained.len().min(place + 100);
                let result = reader.push(&chained[place..end], &mut |_| panic!("it starts"));
                if result.is_err() || end == chained.len() {
                    break result;
                }
                place = reader.next_place() as usize;
                reader.pass();
            };
            assert_eq!(result, Err(CHAINED));

            // Several at once.
            let mut pages = pages(bytes);
            pages.insert(1, other[0].clone());
            assert!(fails(&pages.concat()));
        }
        for start in [&b"\x7FFLAC\x01\0"[..], b"\x80theora\x03\x02\x01", b"Speex   1.2", b"fishead", b""] {
            let mut pages = pages(OPUS);
            pages[0] = page(&pages[0], BEGINS, 0, &[start.len() as u8], start);
            assert!(fails(&join(&pages)), "{start:?}");
        }
    }

    #[test]
    fn descriptions_of_streams_are_passed() {
        for bytes in [VORBIS, OPUS] {
            let mut pages = pages(bytes);
            let mut like = pages[0].clone();
            like[14] ^= 1;
            pages.insert(0, page(&like, BEGINS, 0, &[64], &[&b"fishead\0"[..], &[0; 56]].concat()));
            pages.insert(2, page(&like, 0, 0, &[8], b"fisbone\0"));
            pages.insert(4, page(&like, ENDS, 0, &[0], &[]));
            assert_eq!(all(&pages.concat()), all(bytes));
        }
    }

    #[test]
    fn sizes_are_limited() {
        let with_comments = |size: usize| {
            let mut all = pages(OPUS);
            let comments = large(&all[0], b"OpusTags", size);
            all.splice(1..2, comments);
            join(&all)
        };
        // Pictures of albums are fine, and are not kept.
        for size in [255 * 255, 300_000] {
            assert_eq!(all(&with_comments(size)), all(OPUS));
        }
        let bytes = with_comments(MAX_COMMENTS + 1);
        let mut reader = Reader::new(None, false);
        let mut parts = bytes.chunks(1 << 20);
        let has_failed = parts.any(|part| {
            let result = reader.push(part, &mut |_| panic!("it starts"));
            assert!(reader.packet.kept.len() <= 8 && reader.waiting.len() < MAX_PAGE + (64 << 10));
            result.is_err()
        });
        assert!(has_failed);

        // Code books, and sound.
        let mut books = pages(VORBIS);
        let comments = page(&books[0], 0, 0, &[7], b"\x03vorbis");
        books.splice(1.., large(&books[0], b"\x05vorbis", MAX_PACKET + 1));
        books.insert(1, comments);
        assert!(fails(&join(&books)));
        let mut sound = pages(OPUS);
        sound.splice(2.., large(&sound[0], b"\xF8", MAX_PACKET + 1));
        assert!(fails(&join(&sound)));
    }

    #[test]
    fn broken_headers_are_refused() {
        // The version, the speakers, how fast it is, the blocks, and the last bit.
        let blocks = [(28, 0x8B), (28, 0xB5), (28, 0xEB)];
        for (at, value) in [(7, 1), (11, 0), (11, 9), (14, 0xFF), (29, 0)].into_iter().chain(blocks) {
            let mut pages = pages(VORBIS);
            pages[0][HEAD + 1 + at] = value;
            let bytes = join(&pages);
            let mut reader = crate::Reader::for_file(None);
            let mut has_sound = false;
            let result = reader.push(&bytes, &mut |event| {
                if let Event::Start(start) = event {
                    has_sound = crate::codec::sounds(&start.tracks[0]).is_ok();
                }
            });
            assert!(result.is_err() || !has_sound, "{at}: {value}");
        }
        for (at, value) in [(8, 0x10), (9, 0), (9, 3), (18, 255)] {
            let mut pages = pages(OPUS);
            pages[0][HEAD + 1 + at] = value;
            assert!(fails(&join(&pages)), "{at}: {value}");
        }
        // Nothing but headers, and headers in the place of others.
        for bytes in [VORBIS, OPUS] {
            let mut pages = pages(bytes);
            let (frames, start) =
                load(&mut Reader::new(None, false), &pages[..2].concat(), usize::MAX, 0).unwrap();
            assert!(frames.is_empty() && start.is_none());
            pages.remove(1);
            assert!(fails(&join(&pages)));
        }
    }

    #[test]
    fn modes_of_vorbis_are_found() {
        let private = all(VORBIS)[0].track.private.clone();
        let setup = &private[3 + 30..];
        assert_eq!(vorbis_modes(setup, 1), Some(vec![false, true]));
        assert_eq!(vorbis_modes(setup, 0), None);
        for end in (0..setup.len()).step_by(13) {
            assert_eq!(vorbis_modes(&setup[..end], 1), None, "{end}");
        }
    }

    #[test]
    fn packets_end_where_the_lengths_say() {
        let mut bytes = page(&[0; 18], 0, 0, &[255, 0, 3, 0, 255], &[1; 513]);
        let pieces = |bytes: &[u8]| {
            let page = Page::read(bytes).unwrap().unwrap();
            page.pieces().iter().map(|(piece, is_whole)| (piece.len(), *is_whole)).collect::<Vec<_>>()
        };
        assert_eq!(pieces(&bytes), [(255, true), (3, true), (0, true), (255, false)]);
        assert!(Page::read(&bytes[..bytes.len() - 1]).unwrap().is_none());
        bytes[HEAD] = 254;
        assert!(Page::read(&bytes).is_err());
        // The one that others test with: CRC-32 with 0x04C11DB7, from zero on.
        let table = [SUMS[0], SUMS[1], SUMS[2], SUMS[255]];
        assert_eq!(table, [0, 0x04C1_1DB7, 0x0982_3B6E, 0xB1F7_40B4]);
    }

    #[test]
    fn varied_pages_do_not_panic() {
        let mut state = 7u32;
        let mut next = move || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) as usize
        };
        for bytes in [VORBIS, OPUS] {
            let whole = pages(bytes);
            for round in 0..600 {
                let mut pages = whole.clone();
                for _ in 0..3 {
                    let at = next() % pages.len();
                    let page = &mut pages[at];
                    // Mostly what is said about the page.
                    let end = if round % 3 == 0 { page.len() } else { HEAD.min(page.len()) };
                    page[4 + next() % (end - 4)] = next() as u8;
                    seal(page);
                }
                let bytes = pages.concat();
                for has_parts in [false, true] {
                    let mut reader = Reader::new(Some(bytes.len() as u64), has_parts);
                    let mut result = reader.push(&bytes, &mut |_| ());
                    for time in [SECOND, 0, Nanos::MAX] {
                        if result.is_ok()
                            && let Some(Go::Place(place)) = reader.find(time)
                        {
                            let rest = bytes.get(place as usize..).unwrap_or_default();
                            result = reader.push(rest, &mut |_| ());
                        }
                    }
                    reader.finish(&mut |_| ());
                    _ = reader.restart();
                }
            }
        }
    }
}
