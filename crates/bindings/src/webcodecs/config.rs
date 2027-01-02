//! What scripts say about encoders and decoders:
//! <https://w3c.github.io/webcodecs/#configurations>

use super::color::Tint;
use super::machines::{self, Machine};
use super::{choice, required, ulong};
use crate::webidl::Cx;
use spook_calls::painter::Film;
use spook_js::{JsResult, ObjectId, Value};
use spook_media::{Codec, MAX_CHANNELS, Voice, picture_codec, sound_codec};
use std::sync::Arc;

/// Which of the four interfaces something is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    AudioDecoder,
    VideoDecoder,
    AudioEncoder,
    VideoEncoder,
}

#[derive(Clone, Debug)]
pub struct AudioDecoder {
    pub codec: String,
    pub rate: u32,
    pub channels: u32,
    pub description: Option<Arc<[u8]>>,
}

#[derive(Clone, Debug, Default)]
pub struct VideoDecoder {
    pub codec: String,
    pub description: Option<Arc<[u8]>>,
    pub coded: Option<[u32; 2]>,
    pub aspect: Option<[u32; 2]>,
    pub tint: Option<Tint>,
    pub hardware: Option<&'static str>,
    pub is_quick: Option<bool>,
    pub rotation: f64,
    pub is_flipped: bool,
}

/// <https://w3c.github.io/webcodecs/opus_codec_registration.html#opusencoderconfig>
#[derive(Clone, Debug)]
pub struct Opus {
    pub format: &'static str,
    pub signal: &'static str,
    pub application: &'static str,
    /// In millionths of a second.
    pub length: u32,
    pub effort: u32,
    pub loss: u32,
    pub has_spare: bool,
    pub skips_silence: bool,
}

#[derive(Clone, Debug)]
pub struct AudioEncoder {
    pub codec: String,
    pub rate: u32,
    pub channels: u32,
    pub bits: Option<u64>,
    pub mode: &'static str,
    pub opus: Option<Opus>,
}

#[derive(Clone, Debug)]
pub struct VideoEncoder {
    pub codec: String,
    pub size: [u32; 2],
    pub display: [Option<u32>; 2],
    pub bits: Option<u64>,
    pub frames: Option<f64>,
    hardware: &'static str,
    alpha: &'static str,
    pub layers: Option<String>,
    mode: &'static str,
    latency: &'static str,
    hint: Option<String>,
    /// How H.264 and H.265 would be written, which only comes back as it is.
    shapes: [Option<&'static str>; 2],
}

#[derive(Clone, Debug)]
pub enum Config {
    AudioDecoder(AudioDecoder),
    VideoDecoder(VideoDecoder),
    AudioEncoder(AudioEncoder),
    VideoEncoder(VideoEncoder),
}

const HARDWARE: &[&str] = &["no-preference", "prefer-hardware", "prefer-software"];

/// How long a packet of Opus is if nobody says.
pub const USUAL_LENGTH: u32 = 20_000;
/// How many bits a second Opus can have.
const OPUS_BITS: std::ops::RangeInclusive<u64> = 6000..=510_000;
/// The rates that Opus takes sound from.
const OPUS_RATES: std::ops::RangeInclusive<u32> = 3000..=384_000;

fn codec(cx: &mut Cx, dict: Option<ObjectId>) -> JsResult<String> {
    let codec = required(cx, dict, "codec")?;
    let codec = cx.text(codec)?;
    if codec.trim().is_empty() { cx.type_error("There is no codec") } else { Ok(codec) }
}

fn description(cx: &mut Cx, dict: Option<ObjectId>) -> JsResult<Option<Arc<[u8]>>> {
    let Some(value) = cx.member(dict, "description")? else { return Ok(None) };
    match cx.vm.buffer_source_bytes(value) {
        Some(_) if cx.vm.is_detached(value) => cx.type_error("The description is gone"),
        Some(bytes) => Ok(Some(bytes.into())),
        None => cx.type_error("The description is not a buffer"),
    }
}

fn number(cx: &mut Cx, dict: Option<ObjectId>, name: &str) -> JsResult<Option<u32>> {
    cx.member(dict, name)?.map(|value| ulong(cx, value)).transpose()
}

/// A number that has to be there, and not 0.
fn positive(cx: &mut Cx, dict: Option<ObjectId>, name: &str) -> JsResult<u32> {
    let value = required(cx, dict, name)?;
    match ulong(cx, value)? {
        0 => cx.type_error(&format!("The {name} is 0")),
        number => Ok(number),
    }
}

/// Two sides of which there are both or none, and no empty ones.
fn sides(cx: &mut Cx, width: Option<u32>, height: Option<u32>) -> JsResult<Option<[u32; 2]>> {
    match (width, height) {
        (None, None) => Ok(None),
        (Some(1..), Some(1..)) => Ok(width.zip(height).map(|(width, height)| [width, height])),
        _ => cx.type_error("A size has to have both sides"),
    }
}

/// How many bits a second, which cannot be 0.
fn bits(cx: &mut Cx, dict: Option<ObjectId>) -> JsResult<Option<u64>> {
    match cx.member(dict, "bitrate")?.map(|value| cx.whole(value)).transpose()? {
        Some(0) => cx.type_error("The bitrate is 0"),
        bits => Ok(bits.map(|bits| bits as u64)),
    }
}

impl Opus {
    fn read(cx: &mut Cx, value: Value) -> JsResult<Self> {
        let dict = cx.to_dict(value)?;
        let application = choice(cx, dict, "application", &["audio", "lowdelay", "voip"])?;
        let effort = number(cx, dict, "complexity")?.unwrap_or(5);
        let format = choice(cx, dict, "format", &["opus", "ogg"])?;
        let length = match cx.member(dict, "frameDuration")? {
            Some(value) => cx.whole(value)?,
            None => USUAL_LENGTH as usize,
        };
        let loss = number(cx, dict, "packetlossperc")?.unwrap_or(0);
        let signal = choice(cx, dict, "signal", &["auto", "music", "voice"])?;
        let skips_silence = cx.member_bool(dict, "usedtx")?;
        let has_spare = cx.member_bool(dict, "useinbandfec")?;
        if !(2500..=120_000).contains(&length) || !length.is_multiple_of(2500) {
            return cx.type_error("Packets of Opus cannot have that length");
        }
        if effort > 10 || loss > 100 {
            return cx.type_error("Opus cannot be encoded like this");
        }
        let length = length as u32;
        Ok(Self { format, signal, application, length, effort, loss, has_spare, skips_silence })
    }

    fn write(&self, cx: &mut Cx) -> Value {
        let object = cx.vm.new_object();
        for (name, value) in
            [("format", self.format), ("signal", self.signal), ("application", self.application)]
        {
            let value = cx.vm.new_string(value);
            cx.put(object, name, value);
        }
        cx.put(object, "frameDuration", self.length.into());
        cx.put(object, "complexity", self.effort.into());
        cx.put(object, "packetlossperc", self.loss.into());
        cx.put(object, "useinbandfec", self.has_spare.into());
        cx.put(object, "usedtx", self.skips_silence.into());
        object.into()
    }
}

/// How a stream of H.264 or H.265 is written, under the name of its codec.
fn shape(
    cx: &mut Cx,
    dict: Option<ObjectId>,
    name: &str,
    known: &[&'static str],
) -> JsResult<Option<&'static str>> {
    let Some(value) = cx.member(dict, name)? else { return Ok(None) };
    let inside = cx.to_dict(value)?;
    choice(cx, inside, "format", known).map(Some)
}

impl Config {
    /// Reads a dictionary. Those that no browser could ever support throw.
    pub fn read(cx: &mut Cx, kind: Kind, value: Value) -> JsResult<Self> {
        let dict = cx.to_dict(value)?;
        Ok(match kind {
            Kind::AudioDecoder => {
                let codec = codec(cx, dict)?;
                let description = description(cx, dict)?;
                let channels = positive(cx, dict, "numberOfChannels")?;
                let rate = positive(cx, dict, "sampleRate")?;
                Self::AudioDecoder(AudioDecoder { codec, rate, channels, description })
            }
            Kind::VideoDecoder => {
                let codec = codec(cx, dict)?;
                let height = number(cx, dict, "codedHeight")?;
                let width = number(cx, dict, "codedWidth")?;
                let tint = match cx.member(dict, "colorSpace")? {
                    Some(value) => {
                        let inside = cx.to_dict(value)?;
                        Some(Tint::read(cx, inside)?)
                    }
                    None => None,
                };
                let description = description(cx, dict)?;
                let high = number(cx, dict, "displayAspectHeight")?;
                let wide = number(cx, dict, "displayAspectWidth")?;
                let is_flipped = cx.member_bool(dict, "flip")?;
                let hardware = Some(choice(cx, dict, "hardwareAcceleration", HARDWARE)?);
                let is_quick = Some(cx.member_bool(dict, "optimizeForLatency")?);
                let rotation = cx.member(dict, "rotation")?.map(|it| cx.finite(it)).transpose()?;
                let (coded, aspect) = (sides(cx, width, height)?, sides(cx, wide, high)?);
                let rotation = rotation.unwrap_or(0.0);
                Self::VideoDecoder(VideoDecoder {
                    codec,
                    description,
                    coded,
                    aspect,
                    tint,
                    hardware,
                    is_quick,
                    rotation,
                    is_flipped,
                })
            }
            Kind::AudioEncoder => {
                let bits = bits(cx, dict)?;
                let mode = choice(cx, dict, "bitrateMode", &["variable", "constant"])?;
                let codec = codec(cx, dict)?;
                let channels = positive(cx, dict, "numberOfChannels")?;
                let opus = cx.member(dict, "opus")?.map(|value| Opus::read(cx, value)).transpose()?;
                let rate = positive(cx, dict, "sampleRate")?;
                if codec == "opus" && bits.is_some_and(|bits| !OPUS_BITS.contains(&bits)) {
                    return cx.type_error("Opus cannot have this bitrate");
                }
                Self::AudioEncoder(AudioEncoder { codec, rate, channels, bits, mode, opus })
            }
            Kind::VideoEncoder => {
                let alpha = choice(cx, dict, "alpha", &["discard", "keep"])?;
                let avc = shape(cx, dict, "avc", &["avc", "annexb"])?;
                let bits = bits(cx, dict)?;
                let mode = choice(cx, dict, "bitrateMode", &["variable", "constant", "quantizer"])?;
                let codec = codec(cx, dict)?;
                let hint = cx.member_string(dict, "contentHint")?;
                let high = number(cx, dict, "displayHeight")?;
                let wide = number(cx, dict, "displayWidth")?;
                let frames = cx.member(dict, "framerate")?.map(|it| cx.finite(it)).transpose()?;
                let hardware = choice(cx, dict, "hardwareAcceleration", HARDWARE)?;
                let height = positive(cx, dict, "height")?;
                let hevc = shape(cx, dict, "hevc", &["hevc", "annexb"])?;
                let latency = choice(cx, dict, "latencyMode", &["quality", "realtime"])?;
                let layers = cx.member_string(dict, "scalabilityMode")?;
                let width = positive(cx, dict, "width")?;
                let (size, display) = ([width, height], [wide, high]);
                if display.contains(&Some(0)) || frames.is_some_and(|frames| frames <= 0.0) {
                    return cx.type_error("The display size or the framerate is 0");
                }
                let shapes = [avc, hevc];
                Self::VideoEncoder(VideoEncoder {
                    codec,
                    size,
                    display,
                    bits,
                    frames,
                    hardware,
                    alpha,
                    layers,
                    mode,
                    latency,
                    hint,
                    shapes,
                })
            }
        })
    }

    /// The same as a dictionary, without what we do not know.
    pub fn write(&self, cx: &mut Cx) -> JsResult {
        let object = cx.vm.new_object();
        cx.hold(&[object.into()]);
        let text = |cx: &mut Cx, name: &str, value: &str| {
            let value = cx.vm.new_string(value);
            cx.put(object, name, value);
        };
        let bytes = |cx: &mut Cx, bytes: &Option<Arc<[u8]>>| {
            if let Some(bytes) = bytes {
                let buffer = cx.vm.new_array_buffer(bytes.to_vec());
                cx.put(object, "description", buffer.into());
            }
        };
        let size = |cx: &mut Cx, names: [&str; 2], sides: [Option<u32>; 2]| {
            for (name, side) in names.into_iter().zip(sides) {
                if let Some(side) = side {
                    cx.put(object, name, side.into());
                }
            }
        };
        match self {
            Self::AudioDecoder(config) => {
                text(cx, "codec", &config.codec);
                cx.put(object, "sampleRate", config.rate.into());
                cx.put(object, "numberOfChannels", config.channels.into());
                bytes(cx, &config.description);
            }
            Self::VideoDecoder(config) => {
                let both = |sides: Option<[u32; 2]>| sides.map_or([None; 2], |sides| sides.map(Some));
                text(cx, "codec", &config.codec);
                bytes(cx, &config.description);
                size(cx, ["codedWidth", "codedHeight"], both(config.coded));
                size(cx, ["displayAspectWidth", "displayAspectHeight"], both(config.aspect));
                if let Some(tint) = config.tint {
                    let tint = tint.write(cx);
                    cx.put(object, "colorSpace", tint);
                }
                if let Some(hardware) = config.hardware {
                    text(cx, "hardwareAcceleration", hardware);
                }
                if let Some(is_quick) = config.is_quick {
                    cx.put(object, "optimizeForLatency", is_quick.into());
                }
                cx.put(object, "rotation", config.rotation.into());
                cx.put(object, "flip", config.is_flipped.into());
            }
            Self::AudioEncoder(config) => {
                text(cx, "codec", &config.codec);
                cx.put(object, "sampleRate", config.rate.into());
                cx.put(object, "numberOfChannels", config.channels.into());
                if let Some(bits) = config.bits {
                    cx.put(object, "bitrate", (bits as f64).into());
                }
                text(cx, "bitrateMode", config.mode);
                if let Some(opus) = &config.opus {
                    let opus = opus.write(cx);
                    cx.put(object, "opus", opus);
                }
            }
            Self::VideoEncoder(config) => {
                text(cx, "codec", &config.codec);
                size(cx, ["width", "height"], config.size.map(Some));
                size(cx, ["displayWidth", "displayHeight"], config.display);
                if let Some(bits) = config.bits {
                    cx.put(object, "bitrate", (bits as f64).into());
                }
                if let Some(frames) = config.frames {
                    cx.put(object, "framerate", frames.into());
                }
                text(cx, "hardwareAcceleration", config.hardware);
                text(cx, "alpha", config.alpha);
                if let Some(layers) = &config.layers {
                    text(cx, "scalabilityMode", layers);
                }
                text(cx, "bitrateMode", config.mode);
                text(cx, "latencyMode", config.latency);
                if let Some(hint) = &config.hint {
                    text(cx, "contentHint", hint);
                }
                for (name, shape) in ["avc", "hevc"].into_iter().zip(config.shapes) {
                    if let Some(shape) = shape {
                        let inside = cx.vm.new_object();
                        cx.put(object, name, inside.into());
                        let shape = cx.vm.new_string(shape);
                        cx.put(inside, "format", shape);
                    }
                }
            }
        }
        Ok(object.into())
    }

    /// Whether we have what it asks for. A description can still be a wrong one.
    pub fn is_supported(&self) -> bool {
        match self {
            Self::AudioDecoder(config) => {
                // Files of AAC that describe themselves are not read.
                let is_told = |voice| voice != Voice::Coded(Codec::Aac) || config.description.is_some();
                config.channels as usize <= MAX_CHANNELS && sound_codec(&config.codec).is_some_and(is_told)
            }
            Self::VideoDecoder(config) => picture_codec(&config.codec).is_some(),
            Self::AudioEncoder(config) => {
                // Pages of Ogg would only be of use in files.
                let is_plain = config.opus.as_ref().is_none_or(|opus| opus.format == "opus");
                config.codec == "opus"
                    && config.channels <= 2
                    && OPUS_RATES.contains(&config.rate)
                    && is_plain
            }
            Self::VideoEncoder(config) => {
                config.codec == "vp8"
                    && config.size.iter().all(|side| *side <= Film::MAX_SIDE)
                    && config.alpha == "discard"
                    && config.mode != "quantizer"
                    && config.layer_count().is_some()
            }
        }
    }

    /// What does the work. This can take a while.
    pub fn machine(&self) -> Option<Box<dyn Machine>> {
        if !self.is_supported() {
            return None;
        }
        match self {
            Self::AudioDecoder(config) => machines::audio_decoder(config),
            Self::VideoDecoder(config) => machines::video_decoder(config),
            Self::AudioEncoder(config) => machines::audio_encoder(config),
            Self::VideoEncoder(config) => machines::video_encoder(config),
        }
    }

    pub fn codec(&self) -> &str {
        match self {
            Self::AudioDecoder(AudioDecoder { codec, .. })
            | Self::VideoDecoder(VideoDecoder { codec, .. })
            | Self::AudioEncoder(AudioEncoder { codec, .. })
            | Self::VideoEncoder(VideoEncoder { codec, .. }) => codec,
        }
    }
}

impl VideoEncoder {
    /// How many parts there are of which the later ones can be left out.
    pub fn layer_count(&self) -> Option<u8> {
        match self.layers.as_deref() {
            None | Some("L1T1") => Some(1),
            Some("L1T2") => Some(2),
            Some("L1T3") => Some(3),
            _ => None,
        }
    }
}

/// Reads `VideoEncoderEncodeOptions`.
pub fn wants_key(cx: &mut Cx, index: usize) -> JsResult<bool> {
    let options = cx.dict(index)?;
    cx.member_bool(options, "keyFrame")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_there_is_counts_as_supported() {
        let decoder = |codec: &str, channels| {
            let (codec, description) = (codec.to_owned(), None);
            Config::AudioDecoder(AudioDecoder { codec, rate: 48_000, channels, description })
        };
        assert!(decoder("opus", 2).is_supported() && decoder("pcm-s16", 8).is_supported());
        // Three speakers need a description.
        assert!(decoder("opus", 3).is_supported() && decoder("opus", 3).machine().is_none());
        assert!(decoder("vorbis", 2).is_supported() && decoder("vorbis", 2).machine().is_none());
        for (codec, channels) in [("flac", 2), ("vp8", 2), ("opus", 9), (" mp3 ", 2), ("mp4a.40.2", 2)] {
            assert!(!decoder(codec, channels).is_supported(), "{codec}");
        }
        let film = |codec: &str| {
            Config::VideoDecoder(VideoDecoder { codec: codec.to_owned(), ..VideoDecoder::default() })
        };
        for (codec, is_known) in [("vp8", true), ("av01.0.04M.08", true), ("vp9", false), ("opus", false)] {
            assert_eq!(film(codec).is_supported(), is_known, "{codec}");
            assert_eq!(film(codec).machine().is_some(), is_known, "{codec}");
        }
    }
}
