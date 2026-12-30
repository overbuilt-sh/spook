//! <https://webaudio.github.io/web-audio-api/#AudioBuffer>

use super::{check, count_option, to_float};
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Shape, Tracer, Value};
use spook_webaudio::{Sound, check_buffer};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

/// Where the samples of a channel are.
enum Channel {
    /// Nothing was ever put there.
    Empty,
    /// Nodes may play these, so they do not change.
    Kept(Arc<[f32]>),
    /// In an array that scripts have.
    Shown(Value),
}

pub struct Buffer {
    rate: f32,
    frames: usize,
    channels: RefCell<Vec<Channel>>,
}

impl State for Buffer {
    fn trace(&self, tracer: &mut Tracer) {
        for channel in self.channels.borrow().iter() {
            match channel {
                Channel::Empty => {}
                Channel::Kept(samples) => tracer.add_bytes(samples.len() * size_of::<f32>()),
                Channel::Shown(array) => tracer.value(*array),
            }
        }
    }
}

fn to_floats(bytes: &[u8]) -> Vec<f32> {
    bytes.as_chunks::<4>().0.iter().map(|bytes| f32::from_le_bytes(*bytes)).collect()
}

pub fn to_bytes(samples: &[f32]) -> Vec<u8> {
    samples.iter().flat_map(|sample| sample.to_le_bytes()).collect()
}

/// A new `Float32Array` with these numbers.
pub fn new_array(cx: &mut Cx, samples: &[f32]) -> Value {
    let bytes = cx.vm.new_array_buffer(to_bytes(samples));
    cx.vm.new_view("Float32Array", bytes, 0, samples.len()).into()
}

impl Buffer {
    fn new(channels: usize, frames: usize, rate: f32) -> Self {
        let channels = RefCell::new((0..channels).map(|_| Channel::Empty).collect());
        Self { rate, frames, channels }
    }

    /// The samples as they are now. Arrays without their memory have none.
    fn samples(&self, cx: &Cx, channel: usize) -> Arc<[f32]> {
        match &self.channels.borrow()[channel] {
            Channel::Empty => vec![0.0; self.frames].into(),
            Channel::Kept(samples) => samples.clone(),
            Channel::Shown(array) => to_floats(&cx.vm.buffer_source_bytes(*array).unwrap_or_default()).into(),
        }
    }

    /// The array of a channel, which scripts can write to.
    fn array(&self, cx: &mut Cx, channel: usize) -> Value {
        let array = match &self.channels.borrow()[channel] {
            Channel::Shown(array) => return *array,
            Channel::Kept(samples) => new_array(cx, samples),
            Channel::Empty => {
                let bytes = cx.vm.new_array_buffer(vec![0; self.frames * size_of::<f32>()]);
                cx.vm.new_view("Float32Array", bytes, 0, self.frames).into()
            }
        };
        self.channels.borrow_mut()[channel] = Channel::Shown(array);
        array
    }

    /// <https://webaudio.github.io/web-audio-api/#acquire-the-content>
    pub fn acquire(&self, cx: &mut Cx) -> Arc<Sound> {
        let count = self.channels.borrow().len();
        let mut samples: Vec<Arc<[f32]>> = (0..count).map(|channel| self.samples(cx, channel)).collect();
        if samples.iter().any(|channel| channel.len() != self.frames) {
            samples = vec![Arc::default(); count];
            return Arc::new(Sound { channels: samples, rate: self.rate });
        }
        for (channel, samples) in self.channels.borrow_mut().iter_mut().zip(&samples) {
            if let Channel::Shown(Value::Object(array)) = channel
                && let Shape::View(_, bytes, ..) = cx.vm.shape(*array)
            {
                cx.vm.detach_array_buffer(bytes);
            }
            *channel = Channel::Kept(samples.clone());
        }
        Arc::new(Sound { channels: samples, rate: self.rate })
    }

    /// Copies of all channels.
    pub fn copy(&self, cx: &Cx) -> Vec<Vec<f32>> {
        (0..self.channels.borrow().len()).map(|channel| self.samples(cx, channel).to_vec()).collect()
    }

    pub fn channel_count(&self) -> usize {
        self.channels.borrow().len()
    }

    pub fn rate(&self) -> f32 {
        self.rate
    }
}

/// A silent `AudioBuffer`, whose shape was checked before.
pub fn empty(cx: &mut Cx, channels: usize, frames: usize, rate: f32) -> JsResult {
    cx.create("AudioBuffer", Buffer::new(channels, frames, rate))
}

/// An `AudioBuffer` with samples for each channel, all of the same number.
pub fn filled(cx: &mut Cx, samples: Vec<Vec<f32>>, rate: f32) -> JsResult {
    let frames = samples.first().map_or(0, Vec::len);
    let channels = samples.into_iter().map(|channel| Channel::Kept(channel.into())).collect();
    cx.create("AudioBuffer", Buffer { rate, frames, channels: RefCell::new(channels) })
}

/// An `AudioBuffer?`, as a type error if it is something else.
pub fn nullable(cx: &mut Cx, value: Value) -> JsResult<Option<Rc<Buffer>>> {
    if value.is_nullish() {
        return Ok(None);
    }
    match cx.state_of::<Buffer>(value) {
        Some(buffer) => Ok(Some(buffer)),
        None => cx.type_error("This is not an AudioBuffer"),
    }
}

/// Fails if an argument is no typed array of a kind, or a shared one.
pub fn check_array(cx: &mut Cx, index: usize, kind: &str) -> JsResult {
    let value = cx.arg(index);
    let is_right = value.as_object().is_some_and(|object| {
        matches!(cx.vm.shape(object), Shape::View(name, ..) if name == kind)
            && !cx.vm.is_shared_buffer(object)
    });
    if is_right { Ok(value) } else { cx.type_error(&format!("The argument is not a {kind}")) }
}

/// Writes bytes to the start of an array, as many as fit.
pub fn fill_array(cx: &Cx, array: Value, bytes: &[u8]) {
    if let Some((memory, start, length)) = cx.vm.buffer_source_range(array) {
        let count = length.min(bytes.len());
        memory.borrow_mut()[start..start + count].copy_from_slice(&bytes[..count]);
    }
}

fn channel(cx: &mut Cx, index: usize) -> JsResult<(Rc<Buffer>, usize)> {
    let buffer = cx.state::<Buffer>()?;
    let channel = cx.ulong(index)? as usize;
    if channel >= buffer.channel_count() {
        return cx.throw("IndexSizeError", "The buffer does not have this channel");
    }
    Ok((buffer, channel))
}

pub const AUDIO_BUFFER: Interface = interface("AudioBuffer")
    .constructor(1, |cx| {
        let options = cx.dict(0)?;
        let Some(frames) = cx.member(options, "length")? else {
            return cx.type_error("The option length is missing");
        };
        let frames = cx.vm.to_uint32(frames)? as usize;
        let channels = count_option(cx, options, "numberOfChannels", 1)?;
        let Some(rate) = cx.member(options, "sampleRate")? else {
            return cx.type_error("The option sampleRate is missing");
        };
        let rate = to_float(cx, rate)?;
        let result = check_buffer(channels, frames, rate);
        check(cx, result)?;
        cx.construct(Buffer::new(channels, frames, rate))
    })
    .members(&[
        Get("sampleRate", |cx| Ok(f64::from(cx.state::<Buffer>()?.rate).into())),
        Get("length", |cx| Ok((cx.state::<Buffer>()?.frames as f64).into())),
        Get("duration", |cx| {
            let buffer = cx.state::<Buffer>()?;
            Ok((buffer.frames as f64 / f64::from(buffer.rate)).into())
        }),
        Get("numberOfChannels", |cx| Ok((cx.state::<Buffer>()?.channel_count() as f64).into())),
        Method("getChannelData", 1, |cx| {
            let (buffer, channel) = channel(cx, 0)?;
            Ok(buffer.array(cx, channel))
        }),
        Method("copyFromChannel", 2, |cx| {
            let target = check_array(cx, 0, "Float32Array")?;
            let (buffer, channel) = channel(cx, 1)?;
            let offset = super::count_or(cx, 2, 0)?;
            let samples = buffer.samples(cx, channel);
            let bytes = to_bytes(samples.get(offset..).unwrap_or_default());
            fill_array(cx, target, &bytes);
            Ok(Value::Undefined)
        }),
        Method("copyToChannel", 2, |cx| {
            let source = check_array(cx, 0, "Float32Array")?;
            let (buffer, channel) = channel(cx, 1)?;
            let offset = super::count_or(cx, 2, 0)?;
            let bytes = cx.vm.buffer_source_bytes(source).unwrap_or_default();
            let array = buffer.array(cx, channel);
            if let Some((memory, start, length)) = cx.vm.buffer_source_range(array) {
                let offset = offset.saturating_mul(size_of::<f32>()).min(length);
                let count = bytes.len().min(length - offset);
                let start = start + offset;
                memory.borrow_mut()[start..start + count].copy_from_slice(&bytes[..count]);
            }
            Ok(Value::Undefined)
        }),
    ]);
