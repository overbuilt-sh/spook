//! <https://w3c.github.io/webcodecs/#audiodata-interface>

use super::{Given, out, required, signed, ulong, word};
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Tracer, Value};
use std::cell::RefCell;
use std::sync::Arc;

/// How a number is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Grain {
    U8,
    S16,
    S32,
    F32,
}

impl Grain {
    fn size(self) -> usize {
        match self {
            Self::U8 => 1,
            Self::S16 => 2,
            Self::S32 | Self::F32 => 4,
        }
    }

    /// Writes one number that is in another way. Whole numbers only lose the bits
    /// that there is no place for.
    fn convert(self, to: Self, from: &[u8], out: &mut [u8]) {
        if self == to {
            return out.copy_from_slice(from);
        }
        let whole = match *from {
            [byte] => (i32::from(byte) - 128) << 24,
            [a, b] => i32::from(i16::from_le_bytes([a, b])) << 16,
            [a, b, c, d] if self == Self::S32 => i32::from_le_bytes([a, b, c, d]),
            [a, b, c, d] => {
                let number = f64::from(f32::from_le_bytes([a, b, c, d]));
                // Numbers that are too large become the largest.
                let bits = to.size() * 8 - 1;
                let steps = (1_u64 << bits) as f64;
                let whole = (number * steps).round().clamp(-steps, steps - 1.0);
                (whole as i32) << (31 - bits)
            }
            _ => return,
        };
        match to {
            Self::U8 => out.copy_from_slice(&[((whole >> 24) + 128) as u8]),
            Self::S16 => out.copy_from_slice(&((whole >> 16) as i16).to_le_bytes()),
            Self::S32 => out.copy_from_slice(&whole.to_le_bytes()),
            Self::F32 => {
                out.copy_from_slice(&((f64::from(whole) / 2_147_483_648.0) as f32).to_le_bytes());
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Format {
    grain: Grain,
    /// Whether each speaker has a part of its own.
    is_planar: bool,
}

const FORMATS: &[&str] = &["u8", "s16", "s32", "f32", "u8-planar", "s16-planar", "s32-planar", "f32-planar"];

impl Format {
    fn named(name: &str) -> Self {
        let (grain, is_planar) = match name.strip_suffix("-planar") {
            Some(grain) => (grain, true),
            None => (name, false),
        };
        let grain = match grain {
            "u8" => Grain::U8,
            "s16" => Grain::S16,
            "s32" => Grain::S32,
            _ => Grain::F32,
        };
        Self { grain, is_planar }
    }

    fn name(self) -> &'static str {
        FORMATS.iter().copied().find(|name| Self::named(name) == self).unwrap_or(FORMATS[0])
    }
}

/// What an `AudioData` has.
#[derive(Clone, Debug)]
pub struct Sound {
    format: Format,
    pub rate: f32,
    frames: usize,
    pub channels: usize,
    pub timestamp: i64,
    bytes: Arc<[u8]>,
}

impl Sound {
    /// From one number for each speaker in turn.
    pub fn of_floats(floats: &[f32], rate: u32, channels: usize, timestamp: i64) -> Self {
        Self {
            format: Format { grain: Grain::F32, is_planar: false },
            rate: rate as f32,
            frames: floats.len() / channels.max(1),
            channels,
            timestamp,
            bytes: floats.iter().flat_map(|it| it.to_le_bytes()).collect(),
        }
    }

    /// As one number for each speaker in turn.
    pub fn floats(&self) -> Vec<f32> {
        let format = Format { grain: Grain::F32, is_planar: false };
        let mut bytes = vec![0; self.frames * self.channels * 4];
        self.copy(format, 0, 0, self.frames, &mut bytes);
        bytes.as_chunks().0.iter().map(|it| f32::from_le_bytes(*it)).collect()
    }

    /// Writes `count` moments of one speaker, or of all.
    fn copy(&self, to: Format, plane: usize, start: usize, count: usize, out: &mut [u8]) {
        let size = self.format.grain.size();
        let (first, step) = if to.is_planar { (plane, 1) } else { (0, self.channels) };
        for (at, out) in out.chunks_exact_mut(to.grain.size()).take(count * step).enumerate() {
            let (moment, channel) = (start + at / step, first + at % step);
            let place = if self.format.is_planar {
                channel * self.frames + moment
            } else {
                moment * self.channels + channel
            };
            if let Some(from) = self.bytes.get(place * size..(place + 1) * size) {
                self.format.grain.convert(to.grain, from, out);
            }
        }
    }

    fn duration(&self) -> u64 {
        (self.frames as f64 * 1_000_000.0 / f64::from(self.rate)) as u64
    }

    pub fn object(self, cx: &mut Cx) -> JsResult {
        cx.vm.add_external_bytes(self.bytes.len());
        cx.create("AudioData", Holder::new(self))
    }
}

/// An `AudioData`, which has nothing once it is closed.
pub struct Holder {
    sound: RefCell<Option<Sound>>,
    timestamp: i64,
}

impl State for Holder {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.add_bytes(self.sound.borrow().as_ref().map_or(0, |sound| sound.bytes.len()));
    }
}

impl Holder {
    fn new(sound: Sound) -> Self {
        Self { timestamp: sound.timestamp, sound: RefCell::new(Some(sound)) }
    }

    pub fn get(&self) -> Option<Sound> {
        self.sound.borrow().clone()
    }

    pub fn take(&self) -> Option<Sound> {
        self.sound.take()
    }
}

fn open(cx: &mut Cx) -> JsResult<Sound> {
    match cx.state::<Holder>()?.get() {
        Some(sound) => Ok(sound),
        None => cx.throw("InvalidStateError", "The sound is closed"),
    }
}

fn construct(cx: &mut Cx) -> JsResult {
    let init = cx.dict(0)?;
    let data = required(cx, init, "data")?;
    let format = required(cx, init, "format")?;
    let format = Format::named(word(cx, format, "format", FORMATS)?);
    let channels = required(cx, init, "numberOfChannels")?;
    let channels = ulong(cx, channels)?;
    let frames = required(cx, init, "numberOfFrames")?;
    let frames = ulong(cx, frames)?;
    let rate = required(cx, init, "sampleRate")?;
    let rate = cx.finite(rate)? as f32;
    let timestamp = required(cx, init, "timestamp")?;
    let timestamp = signed(cx, timestamp)?;
    let given = Given::read(cx, data, init)?;
    if !rate.is_finite() || rate <= 0.0 || frames == 0 || channels == 0 {
        return cx.type_error("Sound has to have a rate, moments and speakers");
    }
    given.check(cx)?;
    let wanted = u128::from(frames) * u128::from(channels) * format.grain.size() as u128;
    let Some(wanted) = usize::try_from(wanted).ok().filter(|wanted| *wanted <= given.length(cx)) else {
        return cx.type_error("There are not enough data");
    };
    let mut bytes = given.bytes(cx);
    bytes.truncate(wanted);
    given.detach(cx);
    let (frames, channels) = (frames as usize, channels as usize);
    cx.vm.add_external_bytes(bytes.len());
    cx.construct(Holder::new(Sound { format, rate, frames, channels, timestamp, bytes: bytes.into() }))
}

/// What `AudioDataCopyToOptions` ask for.
struct Part {
    format: Format,
    plane: usize,
    start: usize,
    count: usize,
    size: usize,
}

/// <https://w3c.github.io/webcodecs/#compute-copy-element-count>
fn part(cx: &mut Cx, index: usize) -> JsResult<(Sound, Part)> {
    let options = cx.dict(index)?;
    let format = cx.member(options, "format")?;
    let format = format.map(|it| word(cx, it, "format", FORMATS)).transpose()?.map(Format::named);
    let count = cx.member(options, "frameCount")?.map(|it| ulong(cx, it)).transpose()?;
    let start = cx.member(options, "frameOffset")?.map(|it| ulong(cx, it)).transpose()?;
    let plane = required(cx, options, "planeIndex")?;
    let (plane, start) = (ulong(cx, plane)? as usize, start.unwrap_or(0) as usize);
    let sound = open(cx)?;
    let format = format.unwrap_or(sound.format);
    if plane >= if format.is_planar { sound.channels } else { 1 } {
        return cx.vm.throw_range("There is no such plane");
    }
    if start >= sound.frames {
        return cx.vm.throw_range("The start is after the end");
    }
    let rest = sound.frames - start;
    let count = count.map_or(rest, |count| count as usize);
    if count > rest {
        return cx.vm.throw_range("There is not that much sound");
    }
    let size = count * format.grain.size() * if format.is_planar { 1 } else { sound.channels };
    Ok((sound, Part { format, plane, start, count, size }))
}

fn get(cx: &mut Cx, read: fn(&Sound) -> f64) -> JsResult {
    Ok(cx.state::<Holder>()?.sound.borrow().as_ref().map_or(0.0, read).into())
}

pub const AUDIO_DATA: Interface =
    interface("AudioData").with_dedicated_workers().constructor(1, construct).members(&[
        Get("format", |cx| {
            let name = cx.state::<Holder>()?.sound.borrow().as_ref().map(|sound| sound.format.name());
            cx.nullable(name)
        }),
        Get("sampleRate", |cx| get(cx, |sound| sound.rate.into())),
        Get("numberOfFrames", |cx| get(cx, |sound| sound.frames as f64)),
        Get("numberOfChannels", |cx| get(cx, |sound| sound.channels as f64)),
        Get("duration", |cx| get(cx, |sound| sound.duration() as f64)),
        Get("timestamp", |cx| Ok((cx.state::<Holder>()?.timestamp as f64).into())),
        Method("allocationSize", 1, |cx| Ok(part(cx, 0)?.1.size.into())),
        Method("copyTo", 2, |cx| {
            let to = out(cx, 0)?;
            let (sound, part) = part(cx, 1)?;
            if to.length < part.size {
                return cx.vm.throw_range("The destination is too small");
            }
            to.write(|to| sound.copy(part.format, part.plane, part.start, part.count, &mut to[..part.size]));
            Ok(Value::Undefined)
        }),
        Method("clone", 0, |cx| open(cx)?.object(cx)),
        Method("close", 0, |cx| {
            cx.state::<Holder>()?.take();
            Ok(Value::Undefined)
        }),
    ]);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_become_others() {
        let convert = |from: Grain, to: Grain, bytes: &[u8]| {
            let mut out = vec![0; to.size()];
            from.convert(to, bytes, &mut out);
            out
        };
        let float = |it: f32| it.to_le_bytes();
        assert_eq!(convert(Grain::U8, Grain::S16, &[0]), i16::MIN.to_le_bytes());
        assert_eq!(convert(Grain::S16, Grain::U8, &[0, 0]), [128]);
        assert_eq!(convert(Grain::S32, Grain::F32, &i32::MIN.to_le_bytes()), float(-1.0));
        assert_eq!(convert(Grain::F32, Grain::S32, &float(1.0)), i32::MAX.to_le_bytes());
        assert_eq!(convert(Grain::F32, Grain::S16, &float(-9.0)), i16::MIN.to_le_bytes());
        assert_eq!(convert(Grain::F32, Grain::U8, &float(0.5)), [192]);
        assert_eq!(convert(Grain::F32, Grain::U8, &float(f32::NAN)), [128]);
    }

    #[test]
    fn speakers_are_told_apart() {
        let sound = Sound::of_floats(&[0.0, 1.0, 0.25, 0.5], 8000, 2, 7);
        let planar = Format::named("f32-planar");
        let mut bytes = vec![0; 8];
        sound.copy(planar, 1, 0, 2, &mut bytes);
        assert_eq!(bytes, [1.0_f32.to_le_bytes(), 0.5_f32.to_le_bytes()].concat());
        assert_eq!(sound.floats(), [0.0, 1.0, 0.25, 0.5]);
        assert_eq!((sound.duration(), sound.format.name()), (250, "f32"));
    }
}
