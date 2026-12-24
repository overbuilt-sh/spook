//! The decoders, each behind the same few functions, so that they can be
//! replaced.

use crate::{Broken, Codec, Colors, Look, Picture, Plane, Track, Use};
use fabric_vp9::Samples;
use lewton::audio::{PreviousWindowRight, read_audio_packet_generic};
use lewton::header::{IdentHeader, SetupHeader, read_header_ident, read_header_setup};
use lewton::samples::InterleavedSamples;
use std::sync::Arc;

/// The largest pictures, which is a little more than those of 4K.
pub const MAX_PIXELS: usize = 4096 * 2304;
/// More speakers than this are not told apart.
pub const MAX_CHANNELS: usize = 8;

pub trait Pictures: Send {
    /// Decodes a frame, and gives the pictures that it shows.
    fn decode(&mut self, data: &[u8]) -> Result<Vec<Arc<Picture>>, Broken>;
}

pub trait Sounds: Send {
    /// How many numbers a second has, and for how many speakers.
    fn shape(&self) -> (u32, usize);

    /// Decodes a packet, and adds what is heard, for each speaker in turn.
    fn decode(&mut self, data: &[u8], out: &mut Vec<f32>) -> Result<(), Broken>;
}

pub fn pictures(track: &Track) -> Result<Box<dyn Pictures>, Broken> {
    let Use::Pictures(look) = track.kind else { return Err(Broken("it has no pictures")) };
    match track.codec {
        Codec::Vp8 => Ok(Box::new(Vp8 { decoder: Default::default(), look })),
        Codec::Vp9 => Ok(Box::new(Vp9 { decoder: Default::default(), look })),
        _ => Err(Broken("no decoder knows these pictures")),
    }
}

pub fn sounds(track: &Track) -> Result<Box<dyn Sounds>, Broken> {
    let Use::Sound { channels, .. } = track.kind else { return Err(Broken("it has no sound")) };
    match track.codec {
        Codec::Opus => Ok(Box::new(Opus::new(&track.private, channels)?)),
        Codec::Vorbis => Ok(Box::new(Vorbis::new(&track.private)?)),
        _ => Err(Broken("no decoder knows this sound")),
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

struct Vp9 {
    decoder: fabric_vp9::Decoder,
    look: Look,
}

/// The size that a frame says to have, before anything is made for it, if it
/// says so: <https://storage.googleapis.com/downloads.webmproject.org/docs/vp9/vp9-bitstream-specification-v0.7-20170222-draft.pdf>
/// (6.2).
fn vp9_size(data: &[u8]) -> Option<[usize; 2]> {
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
    // Shown again.
    if bits(1)? == 1 {
        return None;
    }
    let (is_inter, is_shown, is_resilient) = (bits(1)? == 1, bits(1)? == 1, bits(1)? == 1);
    let is_intra_only = is_inter && !is_shown && bits(1)? == 1;
    if is_inter {
        if !is_intra_only {
            return None;
        }
        if !is_resilient {
            bits(2)?;
        }
    }
    if bits(24)? != 0x49_8342 {
        return None;
    }
    if !is_inter || profile > 0 {
        if profile >= 2 {
            bits(1)?;
        }
        const RGB: usize = 7;
        if bits(3)? != RGB {
            bits(1)?;
            if profile & 1 == 1 {
                bits(3)?;
            }
        } else if profile & 1 == 1 {
            bits(1)?;
        }
    }
    if is_inter {
        bits(8)?;
    }
    Some([bits(16)? + 1, bits(16)? + 1])
}

impl Pictures for Vp9 {
    fn decode(&mut self, data: &[u8]) -> Result<Vec<Arc<Picture>>, Broken> {
        if vp9_size(data).is_some_and(|[width, height]| width * height > MAX_PIXELS) {
            return Err(Broken("the pictures are too large"));
        }
        let pictures = self.decoder.decode(data).map_err(|_| Broken("a frame of VP9 is broken"))?;
        let convert = |picture: fabric_vp9::Picture| {
            let shift = picture.bit_depth.saturating_sub(8);
            let planes = picture.planes.map(|plane| Plane {
                stride: plane.stride,
                data: match plane.samples {
                    Samples::Eight(data) => data,
                    Samples::High(data) => data.into_iter().map(|value| (value >> shift) as u8).collect(),
                },
            });
            let colors = match picture.color_space {
                2 | 4 => Colors::Bt709,
                5 => Colors::Bt2020,
                7 => Colors::Rgb,
                _ => Colors::Bt601,
            };
            let picture = Picture {
                width: picture.width,
                height: picture.height,
                planes,
                halved: [picture.subsampling_x == 1, picture.subsampling_y == 1],
                colors,
                is_full: picture.full_range,
            };
            cropped(picture, &self.look)
        };
        Ok(pictures.into_iter().map(convert).collect())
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

impl Vorbis {
    fn new(private: &[u8]) -> Result<Self, Broken> {
        const WRONG: Broken = Broken("the start of Vorbis is broken");
        let [start, _, setup] = vorbis_headers(private).ok_or(WRONG)?;
        let start = read_header_ident(start).map_err(|_| WRONG)?;
        if usize::from(start.audio_channels) > MAX_CHANNELS || start.audio_sample_rate == 0 {
            return Err(Broken("there are too many speakers"));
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

    #[test]
    fn sizes_are_known_before_decoding() {
        // A key frame of profile 0 that is shown, with 1920 by 1080 pixels.
        let bits =
            format!("10{}{}{}{}{:024b}{}{:016b}{:016b}", "00", "0", "0", "10", 0x49_8342, "0010", 1919, 1079);
        let bytes: Vec<u8> = bits
            .as_bytes()
            .chunks(8)
            .map(|byte| byte.iter().fold(0, |value, bit| value << 1 | (bit - b'0')) << (8 - byte.len()))
            .collect();
        assert_eq!(vp9_size(&bytes), Some([1920, 1080]));
        assert_eq!(vp9_size(&bytes[..6]), None);
        assert_eq!(vp8_size(&[0, 0, 0, 0x9D, 1, 0x2A, 64, 0, 48, 0x40]), Some([64, 48]));
    }

    #[test]
    fn headers_of_vorbis_are_found() {
        let private = [&[2, 3, 1][..], b"abc", b"d", b"ef"].concat();
        assert_eq!(vorbis_headers(&private), Some([&b"abc"[..], b"d", b"ef"]));
        assert_eq!(vorbis_headers(&[2, 255]), None);
    }
}
