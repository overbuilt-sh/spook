//! What H.264 and AAC say about themselves. The decoders of the system only get
//! what was checked here: <https://www.itu.int/rec/T-REC-H.264>, ISO/IEC 14496-15
//! and ISO/IEC 14496-3.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use crate::codec::MAX_PIXELS;
use crate::{Broken, Colors};

fn broken<T>(why: &'static str) -> Result<T, Broken> {
    Err(Broken(why))
}

/// Bits, the highest of each byte first.
struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn read(&mut self, count: usize) -> Result<u32, Broken> {
        let mut value = 0;
        for _ in 0..count {
            let Some(byte) = self.bytes.get(self.at / 8) else { return broken("a list of bits ends early") };
            value = value << 1 | u32::from(byte >> (7 - self.at % 8) & 1);
            self.at += 1;
        }
        Ok(value)
    }

    fn flag(&mut self) -> Result<bool, Broken> {
        Ok(self.read(1)? == 1)
    }

    /// A number that is shorter the smaller it is (9.1).
    fn count(&mut self) -> Result<u32, Broken> {
        let mut zeros = 0;
        while !self.flag()? {
            zeros += 1;
            if zeros > 31 {
                return broken("a number is too long");
            }
        }
        Ok((1u32 << zeros) - 1 + self.read(zeros)?)
    }

    /// The same for one that can be negative (9.1.1).
    fn difference(&mut self) -> Result<i64, Broken> {
        let count = i64::from(self.count()?);
        Ok(if count % 2 == 1 { (count + 1) / 2 } else { -count / 2 })
    }

    fn left(&self) -> usize {
        (self.bytes.len() * 8).saturating_sub(self.at)
    }
}

/// Units of H.264, which each start with a byte that says what they are (7.4.1).
mod unit {
    pub const SLICE: u8 = 1;
    pub const KEY_SLICE: u8 = 5;
    pub const SEQUENCE: u8 = 7;
    pub const PICTURE: u8 = 8;
}

/// How many sets of parameters there can be (7.4.2.1.1 and 7.4.2.2).
const MAX_SEQUENCES: usize = 32;
const MAX_PICTURES: usize = 256;

/// What the decoder has to know before the first frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Parameters {
    pub sequences: Vec<Vec<u8>>,
    pub pictures: Vec<Vec<u8>>,
}

/// What is said about all pictures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sequence {
    pub size: [usize; 2],
    pub colors: Colors,
}

/// The slices of a frame, each after its length in 4 bytes.
#[derive(Debug, PartialEq, Eq)]
pub struct Slices {
    pub data: Vec<u8>,
    /// Whether decoding can start here.
    pub is_key: bool,
}

/// Takes the frames of a track apart.
pub struct Splitter {
    /// How many bytes say how long a unit is.
    length: usize,
    pub parameters: Parameters,
}

impl Splitter {
    /// Reads what MP4 has for a track (5.3.3.1 of ISO/IEC 14496-15).
    pub fn new(config: &[u8]) -> Result<Self, Broken> {
        let [1, _, _, _, length, sequences, rest @ ..] = config else {
            return broken("the start of H.264 is broken");
        };
        let mut rest = rest;
        let sequences = take_sets(&mut rest, sequences & 31)?;
        let Some((count, more)) = rest.split_first() else { return broken("the start of H.264 ends early") };
        rest = more;
        let pictures = take_sets(&mut rest, *count)?;
        let parameters = Parameters { sequences, pictures };
        parameters.check()?;
        let length = usize::from(length & 3) + 1;
        if length == 3 {
            return broken("the lengths of H.264 have a strange size");
        }
        Ok(Self { length, parameters })
    }

    /// One that learns the parameters from the frames.
    #[cfg(any(target_os = "macos", test))]
    pub fn open() -> Self {
        Self { length: 4, parameters: Parameters::default() }
    }

    /// Finds the slices of a frame. Parameters that are in it as well come in
    /// place of those from before, and nothing else is kept.
    pub fn split(&mut self, frame: &[u8]) -> Result<Slices, Broken> {
        let mut found = Parameters::default();
        let mut slices = Slices { data: Vec::with_capacity(frame.len() + 16), is_key: false };
        let mut rest = frame;
        while !rest.is_empty() {
            let Some((length, more)) = rest.split_at_checked(self.length) else {
                return broken("a frame of H.264 ends early");
            };
            let length = length.iter().fold(0, |length, byte| length << 8 | usize::from(*byte));
            let Some((unit, more)) = more.split_at_checked(length) else {
                return broken("a frame of H.264 ends early");
            };
            rest = more;
            let Some(first) = unit.first() else { continue };
            match first & 31 {
                kind @ (unit::SLICE | unit::KEY_SLICE) => {
                    slices.is_key |= kind == unit::KEY_SLICE;
                    slices.data.extend((unit.len() as u32).to_be_bytes());
                    slices.data.extend(unit);
                }
                unit::SEQUENCE => found.sequences.push(unit.to_vec()),
                unit::PICTURE => found.pictures.push(unit.to_vec()),
                _ => {}
            }
        }
        if found != Parameters::default() {
            for (all, new) in [
                (&mut self.parameters.sequences, found.sequences),
                (&mut self.parameters.pictures, found.pictures),
            ] {
                if !new.is_empty() {
                    *all = new;
                }
            }
            self.parameters.check()?;
        }
        Ok(slices)
    }
}

/// Takes so many sets of parameters, each after its length in 2 bytes.
fn take_sets(bytes: &mut &[u8], count: u8) -> Result<Vec<Vec<u8>>, Broken> {
    let mut take = || {
        let (length, rest) = bytes.split_first_chunk()?;
        let (set, rest) = rest.split_at_checked(u16::from_be_bytes(*length).into())?;
        *bytes = rest;
        Some(set.to_vec())
    };
    (0..count).map(|_| take().ok_or(Broken("the start of H.264 ends early"))).collect()
}

impl Parameters {
    fn check(&self) -> Result<(), Broken> {
        if self.sequences.len() > MAX_SEQUENCES || self.pictures.len() > MAX_PICTURES {
            return broken("there are too many parameters");
        }
        let is_picture = |set: &Vec<u8>| set.len() > 1 && set[0] & 31 == unit::PICTURE;
        if !self.pictures.iter().all(is_picture) {
            return broken("the parameters of a picture are broken");
        }
        self.sequences.iter().try_for_each(|set| sequence(set).map(|_| ()))
    }

    /// What the first of them says. All must be fine, but films have only one.
    pub fn sequence(&self) -> Result<Sequence, Broken> {
        match (self.sequences.first(), self.pictures.first()) {
            (Some(set), Some(_)) => sequence(set),
            _ => broken("nothing says what the pictures are like"),
        }
    }
}

/// Reads what is said about all pictures (7.3.2.1.1).
fn sequence(unit: &[u8]) -> Result<Sequence, Broken> {
    let [first, content @ ..] = unit else { return broken("the parameters are empty") };
    if first & 31 != unit::SEQUENCE {
        return broken("these are no parameters");
    }
    // A 3 after two zeros is only there so that nothing looks like a start.
    let mut bytes = Vec::with_capacity(content.len());
    let mut zeros = 0;
    for byte in content {
        if zeros >= 2 && *byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if *byte == 0 { zeros + 1 } else { 0 };
        bytes.push(*byte);
    }
    let mut bits = Bits { bytes: &bytes, at: 0 };
    let profile = bits.read(8)?;
    bits.read(16)?;
    bits.count()?;
    match profile {
        66 | 77 | 88 => {}
        100 => {
            if bits.count()? != 1 {
                return broken("the colors have an unusual size");
            }
            if bits.count()? != 0 || bits.count()? != 0 {
                return broken("the pictures have more than 8 bits");
            }
            bits.flag()?;
            if bits.flag()? {
                for list in 0..8 {
                    if bits.flag()? {
                        pass_scales(&mut bits, if list < 6 { 16 } else { 64 })?;
                    }
                }
            }
        }
        _ => return broken("this kind of H.264 is not known"),
    }
    bits.count()?;
    match bits.count()? {
        0 => _ = bits.count()?,
        1 => {
            bits.flag()?;
            bits.difference()?;
            bits.difference()?;
            let count = bits.count()?;
            if count > 255 {
                return broken("the parameters are broken");
            }
            for _ in 0..count {
                bits.difference()?;
            }
        }
        2 => {}
        _ => return broken("the parameters are broken"),
    }
    if bits.count()? > 16 {
        return broken("too many pictures are needed");
    }
    bits.flag()?;
    let [wide, high] = [bits.count()?, bits.count()?].map(|count| count as usize);
    let has_only_frames = bits.flag()?;
    if !has_only_frames {
        bits.flag()?;
    }
    bits.flag()?;
    let fields = if has_only_frames { 1 } else { 2 };
    if wide >= 1 << 12 || high >= 1 << 12 || (wide + 1) * (high + 1) * fields * 256 > MAX_PIXELS {
        return broken("the pictures are too large");
    }
    let (width, height) = ((wide + 1) * 16, (high + 1) * 16 * fields);
    let mut cut = [0; 2];
    if bits.flag()? {
        let mut sides = [0; 4];
        for side in &mut sides {
            *side = bits.count()? as usize;
        }
        cut = [
            sides[0].saturating_add(sides[1]).saturating_mul(2),
            sides[2].saturating_add(sides[3]).saturating_mul(2 * fields),
        ];
    }
    if cut[0] >= width || cut[1] >= height {
        return broken("nothing is left of the pictures");
    }
    let size = [width - cut[0], height - cut[1]];
    let usual = if size[1] >= 720 { Colors::Bt709 } else { Colors::Bt601 };
    // The decoder does not need them, so they may be broken.
    let colors = if bits.flag()? { colors(&mut bits).ok().flatten() } else { None };
    Ok(Sequence { size, colors: colors.unwrap_or(usual) })
}

/// Passes over a list of how much each part of a block counts (7.3.2.1.1.1).
fn pass_scales(bits: &mut Bits, count: usize) -> Result<(), Broken> {
    let (mut last, mut next) = (8, 8);
    for _ in 0..count {
        if next != 0 {
            next = (last + bits.difference()?).rem_euclid(256);
        }
        if next != 0 {
            last = next;
        }
    }
    Ok(())
}

/// What the colors mean (E.1.1).
fn colors(bits: &mut Bits) -> Result<Option<Colors>, Broken> {
    if bits.flag()? && bits.read(8)? == 255 {
        bits.read(32)?;
    }
    if bits.flag()? {
        bits.flag()?;
    }
    if !bits.flag()? {
        return Ok(None);
    }
    bits.read(4)?;
    if !bits.flag()? {
        return Ok(None);
    }
    bits.read(16)?;
    Ok(match bits.read(8)? {
        1 => Some(Colors::Bt709),
        5 | 6 => Some(Colors::Bt601),
        9 => Some(Colors::Bt2020),
        _ => None,
    })
}

/// The kinds of AAC, which build on each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Simple,
    /// Half of the sound is made from the other half.
    HighEfficiency,
    /// One speaker is made from the other as well.
    HighEfficiency2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Aac {
    pub kind: Kind,
    /// Those that are heard.
    pub rate: u32,
    pub channels: u32,
}

/// Reads what AAC is like (1.6.2.1 of ISO/IEC 14496-3).
pub fn aac(config: &[u8]) -> Result<Aac, Broken> {
    const RATES: [u32; 13] =
        [96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8000, 7350];
    let mut bits = Bits { bytes: config, at: 0 };
    let object = |bits: &mut Bits| match bits.read(5)? {
        31 => Ok(32 + bits.read(6)?),
        object => Ok(object),
    };
    let rate = |bits: &mut Bits| match bits.read(4)? as usize {
        15 => bits.read(24),
        at => RATES.get(at).copied().ok_or(Broken("nobody knows this rate")),
    };
    let mut own = object(&mut bits)?;
    let mut heard = rate(&mut bits)?;
    let layout = bits.read(4)?;
    let mut kind = Kind::Simple;
    if own == 5 || own == 29 {
        kind = if own == 5 { Kind::HighEfficiency } else { Kind::HighEfficiency2 };
        heard = rate(&mut bits)?;
        own = object(&mut bits)?;
    }
    if own != 2 {
        return broken("this kind of AAC is not known");
    }
    if bits.flag()? {
        return broken("the frames of AAC have an unusual length");
    }
    if bits.flag()? {
        bits.read(14)?;
    }
    bits.flag()?;
    // Old decoders do not look at what follows (1.6.6.1).
    if kind == Kind::Simple && bits.left() >= 16 && bits.read(11)? == 0x2B7 && object(&mut bits)? == 5 {
        if bits.left() >= 5 && bits.flag()? {
            (kind, heard) = (Kind::HighEfficiency, rate(&mut bits)?);
        }
        if bits.left() >= 12 && bits.read(11)? == 0x548 && bits.flag()? {
            kind = Kind::HighEfficiency2;
        }
    }
    let channels = match layout {
        1 if kind == Kind::HighEfficiency2 => 2,
        1..=3 | 5 | 6 => layout,
        _ => return broken("the speakers are unusual"),
    };
    if !(7350..=96_000).contains(&heard) {
        return broken("nobody hears sound of this rate");
    }
    Ok(Aac { kind, rate: heard, channels })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1280x720 with the colors of BT.709, and 64x48, both made by x264.
    const LARGE: &[u8] = &[
        0x67, 0x64, 0, 0x1F, 0xAC, 0xD9, 0x40, 0x50, 5, 0xBB, 1, 0x6A, 2, 2, 2, 0x80, 0, 0, 3, 0, 0x80, 0, 0,
        0x1E, 7, 0x8C, 0x18, 0xCB,
    ];
    const SMALL: &[u8] = &[
        0x67, 0x64, 0, 0xA, 0xAC, 0xD9, 0x44, 0x7B, 1, 0x10, 0, 0, 3, 0, 0x10, 0, 0, 3, 3, 0x20, 0xF1, 0x22,
        0x59, 0x60,
    ];
    const PICTURE: &[u8] = &[0x68, 0xEB, 0xE3, 0xCB, 0x22, 0xC0];

    fn config(sequence: &[u8]) -> Vec<u8> {
        let head = [1, 0x64, 0, 0x1F, 0xFF, 0xE1, 0, sequence.len() as u8];
        [&head, sequence, &[1, 0, PICTURE.len() as u8], PICTURE].concat()
    }

    fn unit(content: &[u8]) -> Vec<u8> {
        [&(content.len() as u32).to_be_bytes(), content].concat()
    }

    #[test]
    fn sizes_and_colors_are_known_before_decoding() {
        let large = Splitter::new(&config(LARGE)).unwrap().parameters.sequence();
        assert_eq!(large, Ok(Sequence { size: [1280, 720], colors: Colors::Bt709 }));
        let small = Splitter::new(&config(SMALL)).unwrap().parameters.sequence();
        assert_eq!(small, Ok(Sequence { size: [64, 48], colors: Colors::Bt601 }));
        // A kind with 10 bits.
        let mut other = LARGE.to_vec();
        other[1] = 110;
        assert!(Splitter::new(&config(&other)).is_err());
    }

    #[test]
    fn only_slices_and_parameters_are_used() {
        let mut splitter = Splitter::new(&config(LARGE)).unwrap();
        let frame =
            [unit(&[9, 0x10]), unit(SMALL), unit(&[6, 1, 2, 3]), unit(&[0x65, 1, 2]), unit(&[0x41, 7])];
        let slices = splitter.split(&frame.concat()).unwrap();
        assert_eq!(
            slices,
            Slices { data: [0, 0, 0, 3, 0x65, 1, 2, 0, 0, 0, 2, 0x41, 7].into(), is_key: true }
        );
        assert_eq!(splitter.parameters.sequence().unwrap().size, [64, 48]);
        assert_eq!(splitter.parameters.pictures, [PICTURE]);
        assert!(!splitter.split(&unit(&[0x41, 7])).unwrap().is_key);
        assert!(splitter.split(&[0, 0, 0, 9, 0x65]).is_err() && splitter.split(&[0, 0]).is_err());
    }

    #[test]
    fn broken_parameters_do_no_harm() {
        for whole in [LARGE, SMALL] {
            let whole = config(whole);
            for at in 0..whole.len() {
                assert!(at > 7 || Splitter::new(&whole[..at]).is_err());
                for value in 0..=255 {
                    let mut bytes = whole.clone();
                    bytes[at] = value;
                    if let Ok(sequence) =
                        Splitter::new(&bytes).and_then(|splitter| splitter.parameters.sequence())
                    {
                        assert!(sequence.size[0] * sequence.size[1] <= MAX_PIXELS);
                    }
                }
            }
        }
        for bytes in 0..=u16::MAX {
            let _ = aac(&bytes.to_be_bytes());
        }
    }

    #[test]
    fn kinds_of_aac_are_told_apart() {
        let is = |config: &[u8], kind, rate, channels| {
            assert_eq!(aac(config), Ok(Aac { kind, rate, channels }), "{config:x?}");
        };
        is(&[0x12, 0x10], Kind::Simple, 44_100, 2);
        is(&[0x11, 0xB0], Kind::Simple, 48_000, 6);
        // At once, and after what old decoders read.
        is(&[0x2B, 0x92, 8, 0], Kind::HighEfficiency, 44_100, 2);
        is(&[0x13, 0x90, 0x56, 0xE5, 0xA0], Kind::HighEfficiency, 44_100, 2);
        is(&[0xEB, 0x8A, 8, 0], Kind::HighEfficiency2, 44_100, 2);
        is(&[0x13, 0x88, 0x56, 0xE5, 0xA5, 0x48, 0x80], Kind::HighEfficiency2, 44_100, 2);
        // With frames of 960, and with a list of speakers.
        assert!(aac(&[0x12, 0x14]).is_err() && aac(&[0x12, 0]).is_err() && aac(&[0x12]).is_err());
    }
}
