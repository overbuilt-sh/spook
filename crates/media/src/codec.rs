//! The decoders, each behind the same few functions, so that they can be
//! replaced.

#[cfg(target_os = "macos")]
use crate::mpeg::{Splitter, aac};
#[cfg(target_os = "macos")]
use crate::system::{Film, Lost, Voice};
use crate::{Broken, Codec, Colors, Look, Picture, Plane, Track, Use};
use av1oxide::ChromaFormat;
use lewton::audio::{PreviousWindowRight, read_audio_packet_generic};
use lewton::header::{IdentHeader, SetupHeader, read_header_ident, read_header_setup};
use lewton::samples::InterleavedSamples;
use std::sync::{Arc, OnceLock};

/// The largest pictures, which is a little more than those of 4K.
pub const MAX_PIXELS: usize = 4096 * 2304;
/// More speakers than this are not told apart.
pub const MAX_CHANNELS: usize = 8;
/// Moments in a second, as in other browsers. With few, a small file is hours long.
pub(crate) const RATES: std::ops::RangeInclusive<u32> = 3000..=768_000;

/// The decoder of pictures of one track.
pub trait Pictures: Send {
    /// Decodes a frame, and gives the pictures that it shows.
    fn decode(&mut self, data: &[u8]) -> Result<Vec<Arc<Picture>>, Broken>;
}

/// The decoder of sound of one track.
pub trait Sounds: Send {
    /// How many numbers a second has, and for how many speakers.
    fn shape(&self) -> (u32, usize);

    /// Decodes a packet, and adds what is heard, for each speaker in turn.
    fn decode(&mut self, data: &[u8], out: &mut Vec<f32>) -> Result<(), Broken>;
}

/// Decodes H.264 and AAC for a process that cannot reach the decoders of the
/// system, as that of pages.
pub trait Elsewhere: Send + Sync {
    /// The bytes are what the file says about the track, see [`Track::private`].
    fn pictures(&self, config: &[u8]) -> Result<Box<dyn Pictures>, Broken>;
    fn sounds(&self, config: &[u8]) -> Result<Box<dyn Sounds>, Broken>;
}

static ELSEWHERE: OnceLock<Box<dyn Elsewhere>> = OnceLock::new();

/// Has all of H.264 and AAC in this process decoded there. Only the first call
/// counts.
pub fn decode_elsewhere(there: Box<dyn Elsewhere>) {
    let _ = ELSEWHERE.set(there);
}

/// Whether calls can have H.264 in this process.
///
/// Known gap: they do not get to processes that cannot decode or encode it themselves.
pub fn has_live_h264() -> bool {
    cfg!(target_os = "macos") && ELSEWHERE.get().is_none()
}

/// Decodes H.264 with what the system has. Whoever goes on in the middle of a film
/// gets no pictures before one that decoding can start with.
pub fn system_pictures(config: &[u8], goes_on: bool) -> Result<Box<dyn Pictures>, Broken> {
    #[cfg(target_os = "macos")]
    return Ok(Box::new(H264 { lost: usize::from(goes_on), ..H264::new(config)? }));
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (config, goes_on);
        Err(Broken("no decoder knows these pictures"))
    }
}

/// Decodes AAC with what the system has.
pub fn system_sounds(config: &[u8]) -> Result<Box<dyn Sounds>, Broken> {
    #[cfg(target_os = "macos")]
    return Ok(Box::new(Aac::new(config)?));
    #[cfg(not(target_os = "macos"))]
    {
        let _ = config;
        Err(Broken("no decoder knows this sound"))
    }
}

pub(crate) fn pictures(track: &Track) -> Result<Box<dyn Pictures>, Broken> {
    let Use::Pictures(look) = track.kind else { return Err(Broken("it has no pictures")) };
    match track.codec {
        Codec::Vp8 => Ok(Box::new(Vp8 { decoder: Default::default(), look })),
        Codec::Vp9 => Ok(Box::new(Vp9 { look, ..Vp9::default() })),
        Codec::Av1 => Ok(Box::new(Av1::new(look)?)),
        Codec::H264 => match ELSEWHERE.get() {
            Some(there) => there.pictures(&track.private),
            None => system_pictures(&track.private, false),
        },
        _ => Err(Broken("no decoder knows these pictures")),
    }
}

/// Decodes pictures that come one by one, without a file around them. Those of H.264
/// are in units, each after its length in 4 bytes, and say themselves what they are
/// like.
pub struct LivePictures(Box<dyn Pictures>);

impl LivePictures {
    pub fn new(codec: Codec) -> Result<Self, Broken> {
        match codec {
            Codec::Vp8 => Ok(Self(Box::new(Vp8 { decoder: Default::default(), look: Look::default() }))),
            #[cfg(target_os = "macos")]
            Codec::H264 if has_live_h264() => {
                Ok(Self(Box::new(H264 { splitter: Splitter::open(), film: None, lost: 0 })))
            }
            _ => Err(Broken("no decoder knows these pictures")),
        }
    }

    pub fn decode(&mut self, data: &[u8]) -> Result<Vec<Arc<Picture>>, Broken> {
        self.0.decode(data)
    }
}

pub(crate) fn sounds(track: &Track) -> Result<Box<dyn Sounds>, Broken> {
    let Use::Sound { channels, .. } = track.kind else { return Err(Broken("it has no sound")) };
    match track.codec {
        Codec::Opus => Ok(Box::new(Opus::new(&track.private, channels)?)),
        Codec::Vorbis => Ok(Box::new(Vorbis::new(&track.private)?)),
        Codec::Wav => Ok(Box::new(crate::wav::Decoder::new(&track.private)?)),
        Codec::Mp3 => Ok(Box::new(Mp3::new(&track.kind)?)),
        Codec::Aac => match ELSEWHERE.get() {
            Some(there) => there.sounds(&track.private),
            None => system_sounds(&track.private),
        },
        _ => Err(Broken("no decoder knows this sound")),
    }
}

struct Av1 {
    decoder: av1oxide::Decoder,
    look: Look,
}

impl Av1 {
    fn new(look: Look) -> Result<Self, Broken> {
        let config = av1oxide::Config {
            n_threads: std::thread::available_parallelism().map_or(1, |count| count.get().min(4)),
            // Each frame is done before the next one comes.
            max_frame_delay: 1,
            frame_size_limit: MAX_PIXELS as u64,
            allocation_limit: Some(512 << 20),
            ..av1oxide::Config::default()
        };
        let decoder = av1oxide::Decoder::new(config).map_err(|_| Broken("AV1 cannot be decoded here"))?;
        Ok(Self { decoder, look })
    }
}

impl Pictures for Av1 {
    fn decode(&mut self, data: &[u8]) -> Result<Vec<Arc<Picture>>, Broken> {
        const WRONG: Broken = Broken("a frame of AV1 is broken");
        self.decoder.send_packet(&av1oxide::Packet::new(data)).map_err(|_| WRONG)?;
        let mut pictures = Vec::new();
        while let Some(frame) = self.decoder.receive_frame().map_err(|_| WRONG)? {
            let (width, height) = (frame.width(), frame.height());
            let start = self.decoder.sequence_header().ok_or(WRONG)?;
            let colors = match start.mtrx {
                0 => Colors::Rgb,
                1 => Colors::Bt709,
                9 | 10 => Colors::Bt2020,
                // Not told.
                2 if height >= 720 => Colors::Bt709,
                _ => Colors::Bt601,
            };
            let is_full = start.color_range != 0;
            let halved = match frame.chroma_format() {
                ChromaFormat::C444 => [false; 2],
                ChromaFormat::C422 => [true, false],
                ChromaFormat::C420 | ChromaFormat::Monochrome => [true; 2],
            };
            let shift = frame.bit_depth().bits() - 8;
            let mut planes = frame.planes().iter().map(|plane| {
                let rows = (0..plane.height()).filter_map(|y| plane.row(y));
                let mut data = Vec::with_capacity(plane.width() * plane.height());
                for row in rows {
                    match shift {
                        0 => data.extend_from_slice(row),
                        _ => data.extend(
                            row.as_chunks::<2>()
                                .0
                                .iter()
                                .map(|two| (u16::from_le_bytes(*two) >> shift) as u8),
                        ),
                    }
                }
                Plane { data, stride: plane.width() }
            });
            // Pictures without colors have gray in place of them.
            let gray = || {
                let stride = width.div_ceil(2);
                Plane { data: vec![128; stride * height.div_ceil(2)], stride }
            };
            let planes = std::array::from_fn(|_| planes.next().unwrap_or_else(gray));
            pictures.push(cropped(Picture { width, height, planes, halved, colors, is_full }, &self.look));
        }
        Ok(pictures)
    }
}

/// H.264, which macOS decodes.
#[cfg(target_os = "macos")]
struct H264 {
    splitter: Splitter,
    /// The decoder and what it was made for, from the first frame on.
    film: Option<(crate::mpeg::Parameters, Film)>,
    /// How many frames in a row had no picture.
    lost: usize,
}

/// How many frames can be lost until a film is broken. After sleep, all are up to
/// the next one that decoding can start with.
#[cfg(target_os = "macos")]
const MAX_LOST: usize = 600;

#[cfg(target_os = "macos")]
impl H264 {
    fn new(config: &[u8]) -> Result<Self, Broken> {
        Ok(Self { splitter: Splitter::new(config)?, film: None, lost: 0 })
    }
}

#[cfg(target_os = "macos")]
impl Pictures for H264 {
    fn decode(&mut self, data: &[u8]) -> Result<Vec<Arc<Picture>>, Broken> {
        const WRONG: Broken = Broken("a frame of H.264 is broken");
        let slices = self.splitter.split(data)?;
        let parameters = &self.splitter.parameters;
        let sequence = parameters.sequence()?;
        self.film.take_if(|(known, _)| known != parameters);
        if slices.data.is_empty() {
            return Ok(Vec::new());
        }
        // Twice, as the decoder can be gone at the frame that brings it back.
        for _ in 0..2 {
            let film = match &mut self.film {
                Some((_, film)) => film,
                // It was lost, and only goes on where decoding can start.
                None if self.lost > 0 && !slices.is_key => break,
                None => &mut self.film.insert((parameters.clone(), Film::new(parameters)?)).1,
            };
            match film.decode(&slices.data) {
                Ok(picture) => {
                    self.lost = 0;
                    return Ok(vec![Picture { colors: sequence.colors, ..picture }.into()]);
                }
                Err(Lost::Frame) => return Err(WRONG),
                Err(Lost::Decoder) => (self.film, self.lost) = (None, self.lost.max(1)),
            }
        }
        self.lost += 1;
        if self.lost > MAX_LOST { Err(WRONG) } else { Ok(Vec::new()) }
    }
}

/// AAC, which macOS decodes.
#[cfg(target_os = "macos")]
struct Aac {
    voice: Voice,
    shape: (u32, usize),
}

#[cfg(target_os = "macos")]
impl Aac {
    fn new(config: &[u8]) -> Result<Self, Broken> {
        let aac = aac(config)?;
        Ok(Self { voice: Voice::new(&aac, config)?, shape: (aac.rate, aac.channels as usize) })
    }
}

#[cfg(target_os = "macos")]
impl Sounds for Aac {
    fn shape(&self) -> (u32, usize) {
        self.shape
    }

    fn decode(&mut self, data: &[u8], out: &mut Vec<f32>) -> Result<(), Broken> {
        let start = out.len();
        self.voice.decode(data, out)?;
        if self.shape.1 > 2 {
            // AAC has the speaker in the middle first, and we the left one.
            out[start..].chunks_exact_mut(self.shape.1).for_each(|moment| moment.swap(0, 1));
        }
        Ok(())
    }
}

/// The part of a picture that the file wants to be seen.
fn cropped(mut picture: Picture, look: &Look) -> Arc<Picture> {
    let [left, top] = look.crop.map(|by| by as usize);
    if left + top > 0 && left < picture.width && top < picture.height {
        for (index, plane) in picture.planes.iter_mut().enumerate() {
            let half = |by: usize, halved: bool| if halved && index > 0 { by / 2 } else { by };
            let from = half(top, picture.halved[1]) * plane.stride + half(left, picture.halved[0]);
            plane.data.drain(..from.min(plane.data.len()));
            // Rows still have the same length, so the last one ends early.
            let whole = plane.data.len().next_multiple_of(plane.stride.max(1));
            plane.data.resize(whole, 0);
        }
        (picture.width, picture.height) = (picture.width - left, picture.height - top);
        // What is cut off on the other side.
        picture.width = picture.width.min(look.size[0].max(1) as usize);
        picture.height = picture.height.min(look.size[1].max(1) as usize);
    }
    picture.into()
}

struct Vp8 {
    decoder: fabric_vp8::Decoder,
    look: Look,
}

/// The size of a key frame, before anything is made for it:
/// <https://www.rfc-editor.org/rfc/rfc6386#section-9.1>
fn vp8_size(data: &[u8]) -> Option<[usize; 2]> {
    let [first, _, _, 0x9D, 0x01, 0x2A, a, b, c, d, ..] = *data else { return None };
    let side = |low, high| usize::from(u16::from_le_bytes([low, high]) & 0x3FFF);
    (first & 1 == 0).then(|| [side(a, b), side(c, d)])
}

impl Pictures for Vp8 {
    fn decode(&mut self, data: &[u8]) -> Result<Vec<Arc<Picture>>, Broken> {
        if vp8_size(data).is_some_and(|[width, height]| width * height > MAX_PIXELS) {
            return Err(Broken("the pictures are too large"));
        }
        let picture = self.decoder.decode(data).map_err(|_| Broken("a frame of VP8 is broken"))?;
        let convert = |picture: fabric_vp8::Picture| {
            let planes = [
                Plane { data: picture.y, stride: picture.y_stride },
                Plane { data: picture.u, stride: picture.uv_stride },
                Plane { data: picture.v, stride: picture.uv_stride },
            ];
            let (width, height) = (picture.width, picture.height);
            let picture = Picture { width, height, planes, halved: [true; 2], ..Picture::default() };
            cropped(picture, &self.look)
        };
        Ok(picture.map(convert).into_iter().collect())
    }
}

#[derive(Default)]
struct Vp9 {
    decoder: rusty_vp9::Vp9Decoder,
    look: Look,
    /// Those of the last frame that said so.
    colors: Colors,
    is_full: bool,
}

/// What a frame says about itself before anything is made for it:
/// <https://storage.googleapis.com/downloads.webmproject.org/docs/vp9/vp9-bitstream-specification-v0.7-20170222-draft.pdf>
/// (6.2).
#[derive(Debug, Default, PartialEq)]
struct Vp9Start {
    /// `None` if it is that of another frame.
    size: Option<[usize; 2]>,
    /// The number of the colors, and whether they use all of the range.
    colors: Option<(usize, bool)>,
}

/// Returns `None` if it ends early, or is something else.
fn vp9_start(data: &[u8]) -> Option<Vp9Start> {
    let mut place = 0;
    let mut bits = |count: usize| {
        (0..count).try_fold(0usize, |value, _| {
            let byte = data.get(place / 8)?;
            let bit = byte >> (7 - place % 8) & 1;
            place += 1;
            Some(value << 1 | usize::from(bit))
        })
    };
    if bits(2)? != 2 {
        return None;
    }
    let profile = bits(1)? | bits(1)? << 1;
    if profile == 3 {
        bits(1)?;
    }
    let mut start = Vp9Start::default();
    // Shown again.
    if bits(1)? == 1 {
        return Some(start);
    }
    let (is_inter, is_shown, is_resilient) = (bits(1)? == 1, bits(1)? == 1, bits(1)? == 1);
    let is_intra_only = is_inter && !is_shown && bits(1)? == 1;
    if is_inter && !is_resilient {
        bits(2)?;
    }
    if is_inter && !is_intra_only {
        // Which frames it replaces, and which it is made from.
        bits(8 + 3 * 4)?;
        for _ in 0..3 {
            if bits(1)? == 1 {
                return Some(start);
            }
        }
    } else {
        if bits(24)? != 0x49_8342 {
            return None;
        }
        if !is_inter || profile > 0 {
            if profile >= 2 {
                bits(1)?;
            }
            const RGB: usize = 7;
            let colors = bits(3)?;
            let is_full = colors == RGB || bits(1)? == 1;
            if profile & 1 == 1 {
                bits(if colors == RGB { 1 } else { 3 })?;
            }
            start.colors = Some((colors, is_full));
        }
        if is_inter {
            bits(8)?;
        }
    }
    start.size = Some([bits(16)? + 1, bits(16)? + 1]);
    Some(start)
}

/// The frames in a packet, which can have some that are not shown (Annex B).
fn vp9_frames(data: &[u8]) -> Vec<&[u8]> {
    let find = || {
        let last = *data.last().filter(|last| *last >> 5 == 0b110)?;
        let (bytes, count) = (usize::from(last >> 3 & 3) + 1, usize::from(last & 7) + 1);
        let start = data.len().checked_sub(2 + bytes * count).filter(|start| data[*start] == last)?;
        let sizes = data[start + 1..data.len() - 1].chunks_exact(bytes);
        let mut rest = &data[..start];
        let mut frames = Vec::with_capacity(count);
        for size in sizes {
            let size = size.iter().rev().fold(0, |size, byte| size << 8 | usize::from(*byte));
            let (frame, after) = rest.split_at_checked(size)?;
            rest = after;
            frames.push(frame);
        }
        Some(frames)
    };
    find().unwrap_or_else(|| vec![data])
}

impl Pictures for Vp9 {
    fn decode(&mut self, data: &[u8]) -> Result<Vec<Arc<Picture>>, Broken> {
        const WRONG: Broken = Broken("a frame of VP9 is broken");
        for start in vp9_frames(data).into_iter().filter_map(vp9_start) {
            if start.size.is_some_and(|[width, height]| width * height > MAX_PIXELS) {
                return Err(Broken("the pictures are too large"));
            }
            if let Some((colors, is_full)) = start.colors {
                self.is_full = is_full;
                self.colors = match colors {
                    2 | 4 => Colors::Bt709,
                    5 => Colors::Bt2020,
                    7 => Colors::Rgb,
                    _ => Colors::Bt601,
                };
            }
        }
        self.decoder.push(data, None).map_err(|_| WRONG)?;
        let mut pictures = Vec::new();
        loop {
            let picture = match self.decoder.next_frame() {
                Ok(picture) => picture,
                Err(rusty_vp9::Error::Again) => return Ok(pictures),
                Err(_) => return Err(WRONG),
            };
            let mut planes = picture.planes.into_iter().zip(picture.strides).map(|(data, stride)| {
                if picture.bit_depth == 8 {
                    return Plane { data, stride };
                }
                let shift = picture.bit_depth - 8;
                let values = data.as_chunks::<2>().0.iter().map(|two| u16::from_le_bytes(*two) >> shift);
                Plane { data: values.map(|value| value as u8).collect(), stride: stride / 2 }
            });
            let picture = Picture {
                width: picture.width as usize,
                height: picture.height as usize,
                planes: std::array::from_fn(|_| planes.next().unwrap_or_default()),
                halved: [picture.subsampling_x == 1, picture.subsampling_y == 1],
                colors: self.colors,
                is_full: self.is_full,
            };
            pictures.push(cropped(picture, &self.look));
        }
    }
}

struct Opus {
    decoder: fabric_opus::MultistreamDecoder,
    gain: f32,
}

impl Opus {
    fn new(head: &[u8], channels: u32) -> Result<Self, Broken> {
        const WRONG: Broken = Broken("the start of Opus is broken");
        // Files with one or two speakers often do without.
        let usual = [&b"OpusHead\x01"[..], &[channels.clamp(1, 2) as u8], &[0, 0, 0x80, 0xBB, 0, 0, 0, 0, 0]]
            .concat();
        let head = if head.is_empty() { &usual } else { head };
        let head = fabric_opus::OpusHead::parse(head).map_err(|_| WRONG)?;
        if usize::from(head.channels) > MAX_CHANNELS {
            return Err(Broken("there are too many speakers"));
        }
        let decoder = fabric_opus::MultistreamDecoder::new(&head).map_err(|_| WRONG)?;
        Ok(Self { decoder, gain: head.gain() })
    }
}

impl Sounds for Opus {
    fn shape(&self) -> (u32, usize) {
        (48_000, self.decoder.channels())
    }

    fn decode(&mut self, data: &[u8], out: &mut Vec<f32>) -> Result<(), Broken> {
        let sound = self.decoder.decode(data).map_err(|_| Broken("a packet of Opus is broken"))?;
        out.extend(sound.into_iter().map(|value| value * self.gain));
        Ok(())
    }
}

struct Mp3 {
    decoder: nanomp3_core::Decoder,
    rate: u32,
    channels: usize,
}

impl Mp3 {
    fn new(kind: &Use) -> Result<Self, Broken> {
        match *kind {
            Use::Sound { rate, channels: channels @ 1..=2 } if RATES.contains(&rate) => {
                Ok(Self { decoder: nanomp3_core::Decoder::new(), rate, channels: channels as usize })
            }
            _ => Err(Broken("there is no such MP3")),
        }
    }
}

impl Sounds for Mp3 {
    fn shape(&self) -> (u32, usize) {
        (self.rate, self.channels)
    }

    fn decode(&mut self, data: &[u8], out: &mut Vec<f32>) -> Result<(), Broken> {
        let mut sound = [0.0; nanomp3_core::MAX_SAMPLES_PER_FRAME];
        let Ok(info) = self.decoder.decode(data, &mut sound).1 else {
            // Without those before it, a frame cannot be decoded. Broken ones are
            // short, so nobody misses them.
            let usual = if self.rate >= 32_000 { 1152 } else { 576 };
            out.resize(out.len() + usual * self.channels, 0.0);
            return Ok(());
        };
        if info.sample_rate != self.rate {
            return Err(Broken("the sound is faster or slower than the file says"));
        }
        let own = usize::from(info.channels.num());
        let sound = &sound[..info.samples_produced * own];
        match (own, self.channels) {
            (1, 2) => out.extend(sound.iter().flat_map(|value| [*value; 2])),
            (2, 1) => out.extend(sound.as_chunks::<2>().0.iter().map(|[left, right]| (left + right) / 2.0)),
            _ => out.extend(sound),
        }
        Ok(())
    }
}

/// How many numbers all code books of a film can have. Encoders use some ten
/// thousand.
const MAX_BOOKS: u64 = 1 << 20;

struct Vorbis {
    start: IdentHeader,
    setup: SetupHeader,
    window: PreviousWindowRight,
}

/// The three headers of Vorbis in a WebM file, one after the other:
/// <https://www.matroska.org/technical/codec_specs.html#a_vorbis>
fn vorbis_headers(private: &[u8]) -> Option<[&[u8]; 3]> {
    let (2, mut rest) = private.split_first().map(|(count, rest)| (*count, rest))? else { return None };
    let mut size = || {
        let mut size = 0;
        loop {
            let (byte, after) = rest.split_first()?;
            rest = after;
            size += usize::from(*byte);
            if *byte < 255 {
                return Some(size);
            }
        }
    };
    let (first, second) = (size()?, size()?);
    let (first, rest) = rest.split_at_checked(first)?;
    let (second, third) = rest.split_at_checked(second)?;
    Some([first, second, third])
}

/// Bits as Vorbis has them, the lowest of each byte first.
struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn read(&mut self, count: u32) -> Option<u32> {
        let mut value = 0;
        for index in 0..count {
            let bit = self.bytes.get(self.at / 8)? >> (self.at % 8) & 1;
            value |= u32::from(bit) << index;
            self.at += 1;
        }
        Some(value)
    }
}

/// Whether the code books of a setup header are of a size that makes sense. A
/// few bytes can ask for gigabytes, and `lewton` would take them.
/// <https://xiph.org/vorbis/doc/Vorbis_I_spec.html#x1-470003>
fn has_sane_books(setup: &[u8]) -> Option<bool> {
    pass_books(&mut Bits { bytes: setup.get(7..)?, at: 0 })
}

/// Reads up to the end of the code books, or until they are too large.
fn pass_books(bits: &mut Bits) -> Option<bool> {
    let mut all = 0;
    for _ in 0..=bits.read(8)? {
        if bits.read(24)? != 0x56_4342 {
            return None;
        }
        let (size, entries) = (bits.read(16)?, bits.read(24)?);
        all += u64::from(entries) * u64::from(size.max(1));
        if all > MAX_BOOKS {
            return Some(false);
        }
        if bits.read(1)? == 1 {
            bits.read(5)?;
            let mut known = 0;
            while known < entries {
                let left = entries - known;
                known += bits.read(u32::BITS - left.leading_zeros())?;
                if known > entries {
                    return None;
                }
            }
        } else {
            let is_sparse = bits.read(1)? == 1;
            for _ in 0..entries {
                if !is_sparse || bits.read(1)? == 1 {
                    bits.read(5)?;
                }
            }
        }
        let kind = bits.read(4)?;
        if kind == 0 {
            continue;
        }
        bits.read(32)?;
        bits.read(32)?;
        let length = bits.read(4)? + 1;
        bits.read(1)?;
        let count = match kind {
            // The largest whose power still fits.
            1 if size > 0 => {
                let fits =
                    |value: &u64| value.checked_pow(size).is_some_and(|power| power <= u64::from(entries));
                (1..=u64::from(entries)).take_while(fits).count()
            }
            2 => entries as usize * size as usize,
            _ => return None,
        };
        bits.at += count * length as usize;
    }
    Some(true)
}

/// Whether each mode of a setup header has long blocks, which tells how long a
/// packet is without decoding it. `None` if the header is broken.
/// <https://xiph.org/vorbis/doc/Vorbis_I_spec.html#x1-650004.2.4>
pub(crate) fn vorbis_modes(setup: &[u8], channels: u8) -> Option<Vec<bool>> {
    let mut bits = Bits { bytes: setup.get(7..)?, at: 0 };
    if !pass_books(&mut bits)? {
        return None;
    }
    // Times, which are always zero.
    for _ in 0..=bits.read(6)? {
        (bits.read(16)? == 0).then_some(())?;
    }
    // Floors.
    for _ in 0..=bits.read(6)? {
        match bits.read(16)? {
            0 => {
                bits.at += 8 + 16 + 16 + 6 + 8;
                bits.at += 8 * (bits.read(4)? as usize + 1);
            }
            1 => {
                let mut classes = Vec::new();
                for _ in 0..bits.read(5)? {
                    classes.push(bits.read(4)? as usize);
                }
                let mut sizes = Vec::new();
                for _ in 0..classes.iter().max().map_or(0, |last| last + 1) {
                    sizes.push(bits.read(3)? as usize + 1);
                    let books = bits.read(2)?;
                    bits.at += if books > 0 { 8 } else { 0 };
                    bits.at += 8 * (1 << books);
                }
                bits.at += 2;
                let width = bits.read(4)? as usize;
                bits.at += width * classes.iter().map(|class| sizes[*class]).sum::<usize>();
            }
            _ => return None,
        }
    }
    // Residues.
    for _ in 0..=bits.read(6)? {
        bits.at += 16 + 3 * 24;
        let count = bits.read(6)?;
        bits.at += 8;
        let mut books = 0;
        for _ in 0..=count {
            books += bits.read(3)?.count_ones();
            if bits.read(1)? == 1 {
                books += bits.read(5)?.count_ones();
            }
        }
        bits.at += 8 * books as usize;
    }
    // Mappings.
    let width = u8::BITS - channels.checked_sub(1)?.leading_zeros();
    for _ in 0..=bits.read(6)? {
        (bits.read(16)? == 0).then_some(())?;
        let parts = if bits.read(1)? == 1 { bits.read(4)? as usize + 1 } else { 1 };
        if bits.read(1)? == 1 {
            bits.at += (bits.read(8)? as usize + 1) * 2 * width as usize;
        }
        (bits.read(2)? == 0).then_some(())?;
        bits.at += if parts > 1 { 4 * usize::from(channels) } else { 0 } + 24 * parts;
    }
    let mut modes = Vec::new();
    for _ in 0..=bits.read(6)? {
        modes.push(bits.read(1)? == 1);
        (bits.read(32)? == 0).then_some(())?;
        bits.at += 8;
    }
    (bits.read(1)? == 1).then_some(modes)
}

impl Vorbis {
    fn new(private: &[u8]) -> Result<Self, Broken> {
        const WRONG: Broken = Broken("the start of Vorbis is broken");
        let [start, _, setup] = vorbis_headers(private).ok_or(WRONG)?;
        let start = read_header_ident(start).map_err(|_| WRONG)?;
        if usize::from(start.audio_channels) > MAX_CHANNELS {
            return Err(Broken("there are too many speakers"));
        }
        if !has_sane_books(setup).ok_or(WRONG)? {
            return Err(Broken("the code books of Vorbis are too large"));
        }
        if !RATES.contains(&start.audio_sample_rate) {
            return Err(Broken("nobody hears sound of this rate"));
        }
        let sizes = (start.blocksize_0, start.blocksize_1);
        let setup = read_header_setup(setup, start.audio_channels, sizes).map_err(|_| WRONG)?;
        Ok(Self { start, setup, window: PreviousWindowRight::new() })
    }
}

impl Sounds for Vorbis {
    fn shape(&self) -> (u32, usize) {
        (self.start.audio_sample_rate, self.start.audio_channels.into())
    }

    fn decode(&mut self, data: &[u8], out: &mut Vec<f32>) -> Result<(), Broken> {
        let sound: InterleavedSamples<f32> =
            read_audio_packet_generic(&self.start, &self.setup, data, &mut self.window)
                .map_err(|_| Broken("a packet of Vorbis is broken"))?;
        out.extend(sound.samples);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(bits: &str) -> Vec<u8> {
        let byte =
            |bits: &[u8]| bits.iter().fold(0, |value, bit| value << 1 | (bit - b'0')) << (8 - bits.len());
        bits.as_bytes().chunks(8).map(byte).collect()
    }

    #[test]
    fn code_books_cannot_be_huge() {
        let book = |size: u32, entries: u32| {
            // In order: all entries have codes of the same length.
            let count = u32::BITS - entries.leading_zeros();
            let mut bits = Vec::new();
            for (value, length) in
                [(0, 8), (0x56_4342, 24), (size, 16), (entries, 24), (1, 1), (3, 5), (entries, count), (0, 4)]
            {
                bits.extend((0..length).map(|at| value >> at & 1));
            }
            let bytes =
                bits.chunks(8).map(|bits| bits.iter().rev().fold(0, |all, bit| all << 1 | *bit as u8));
            [vec![5], b"vorbis".to_vec(), bytes.collect()].concat()
        };
        assert_eq!(has_sane_books(&book(4, 81)), Some(true));
        assert_eq!(has_sane_books(&book(100, 1 << 23)), Some(false));
        assert_eq!(has_sane_books(&book(4, 81)[..15]), None);
    }

    #[test]
    fn packets_can_have_many_frames() {
        // Two frames of one and two bytes.
        let index = 0b1100_0001;
        assert_eq!(vp9_frames(&[1, 2, 3, index, 1, 2, index]), [&[1][..], &[2, 3]]);
        assert_eq!(vp9_frames(&[1, index, 1, 2, index]), [[1, index, 1, 2, index]]);
        assert_eq!(vp9_frames(&[1, 2]), [[1, 2]]);
        assert!(vp9_frames(&[index]) == [[index]] && vp9_frames(&[]) == [[0; 0]]);
    }

    #[test]
    fn sizes_are_known_before_decoding() {
        // A key frame of profile 0 that is shown, with 1920 by 1080 pixels.
        let bits =
            format!("10{}{}{}{}{:024b}{}{:016b}{:016b}", "00", "0", "0", "10", 0x49_8342, "0010", 1919, 1079);
        let bytes = pack(&bits);
        let start = Vp9Start { size: Some([1920, 1080]), colors: Some((1, false)) };
        assert_eq!(vp9_start(&bytes), Some(start));
        assert_eq!(vp9_start(&bytes[..6]), None);
        // One that takes the place of others, and has a size of its own.
        let bits = format!("10000101{}{}{}{:016b}{:016b}", "0", "1".repeat(20), "000", 63, 47);
        let bytes = pack(&bits);
        assert_eq!(vp9_start(&bytes), Some(Vp9Start { size: Some([64, 48]), colors: None }));
        assert_eq!(vp8_size(&[0, 0, 0, 0x9D, 1, 0x2A, 64, 0, 48, 0x40]), Some([64, 48]));
    }

    #[test]
    fn headers_of_vorbis_are_found() {
        let private = [&[2, 3, 1][..], b"abc", b"d", b"ef"].concat();
        assert_eq!(vorbis_headers(&private), Some([&b"abc"[..], b"d", b"ef"]));
        assert_eq!(vorbis_headers(&[2, 255]), None);
    }
}
