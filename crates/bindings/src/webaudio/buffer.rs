//! `AudioBuffer`: <https://webaudio.github.io/web-audio-api/#AudioBuffer>

use super::{fault_error, finish, float_of, ulong_arg};
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Shape, Tracer, Value};
use spook_webaudio::AudioBuffer;
use std::cell::RefCell;

pub struct ScriptBuffer {
    pub buffer: RefCell<AudioBuffer>,
}

impl State for ScriptBuffer {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.add_bytes(self.buffer.borrow().byte_len());
    }
}

pub fn make(cx: &mut Cx, buffer: AudioBuffer) -> JsResult<Value> {
    cx.create("AudioBuffer", ScriptBuffer { buffer: RefCell::new(buffer) })
}

fn this_buffer(cx: &mut Cx) -> JsResult<AudioBuffer> {
    cx.state::<ScriptBuffer>().map(|state| state.buffer.borrow().clone())
}

fn construct(cx: &mut Cx) -> JsResult<Value> {
    let options = cx.dict(0)?;
    let channels = match cx.member(options, "numberOfChannels")? {
        Some(value) => cx.vm.to_uint32(value)? as usize,
        None => 1,
    };
    let length = match cx.member(options, "length")? {
        Some(value) => cx.vm.to_uint32(value)? as usize,
        None => return cx.type_error("options.length is required"),
    };
    let sample_rate = match cx.member(options, "sampleRate")? {
        Some(value) => float_of(cx, value)?,
        None => return cx.type_error("options.sampleRate is required"),
    };
    let buffer = match AudioBuffer::new(channels, length, sample_rate) {
        Ok(buffer) => buffer,
        Err(fault) => return Err(fault_error(cx, fault)),
    };
    cx.construct(ScriptBuffer { buffer: RefCell::new(buffer) })
}

fn get_channel_data(cx: &mut Cx) -> JsResult<Value> {
    let channel = ulong_arg(cx, 0)? as usize;
    let buffer = this_buffer(cx)?;
    let Some(bytes) = buffer.channel_bytes(channel) else {
        return cx.throw("IndexSizeError", "The channel does not exist");
    };
    let raw = cx.vm.new_buffer_over(bytes, None, false);
    let view = cx.vm.new_view("Float32Array", raw, 0, buffer.length());
    Ok(view.into())
}

fn float32_argument(cx: &mut Cx, index: usize) -> JsResult<Value> {
    let value = cx.arg(index);
    let is_float32 = value
        .as_object()
        .is_some_and(|object| matches!(cx.vm.shape(object), Shape::View("Float32Array", ..)));
    if !is_float32 {
        return cx.type_error("The argument is not a Float32Array");
    }
    Ok(value)
}

fn copy_from_channel(cx: &mut Cx) -> JsResult<Value> {
    let destination = float32_argument(cx, 0)?;
    let channel = ulong_arg(cx, 1)? as usize;
    let offset = if cx.has(2) { ulong_arg(cx, 2)? as usize } else { 0 };
    let buffer = this_buffer(cx)?;
    if channel >= buffer.channels() {
        return cx.throw("IndexSizeError", "The channel does not exist");
    }
    let Some((memory, start, length)) = cx.vm.buffer_source_range(destination) else {
        return Ok(Value::Undefined);
    };
    let available = buffer.length().saturating_sub(offset);
    let count = available.min(length / 4);
    let mut values = vec![0.0f32; count];
    finish(cx, buffer.copy_from_channel(&mut values, channel, offset))?;
    let mut bytes = memory.borrow_mut();
    if let Some(part) = bytes.get_mut(start..start + count * 4) {
        for (index, value) in values.iter().enumerate() {
            part[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
    Ok(Value::Undefined)
}

fn copy_to_channel(cx: &mut Cx) -> JsResult<Value> {
    let source = float32_argument(cx, 0)?;
    let channel = ulong_arg(cx, 1)? as usize;
    let offset = if cx.has(2) { ulong_arg(cx, 2)? as usize } else { 0 };
    let buffer = this_buffer(cx)?;
    if channel >= buffer.channels() {
        return cx.throw("IndexSizeError", "The channel does not exist");
    }
    let bytes = cx.vm.buffer_source_bytes(source).unwrap_or_default();
    let values: Vec<f32> = bytes.as_chunks::<4>().0.iter().map(|chunk| f32::from_le_bytes(*chunk)).collect();
    let result = buffer.copy_to_channel(&values, channel, offset);
    finish(cx, result)?;
    Ok(Value::Undefined)
}

pub const AUDIO_BUFFER: Interface = interface("AudioBuffer").constructor(1, construct).members(&[
    Get("sampleRate", |cx| Ok(f64::from(this_buffer(cx)?.sample_rate()).into())),
    Get("length", |cx| Ok((this_buffer(cx)?.length() as f64).into())),
    Get("duration", |cx| Ok(this_buffer(cx)?.duration().into())),
    Get("numberOfChannels", |cx| Ok((this_buffer(cx)?.channels() as f64).into())),
    Method("getChannelData", 1, get_channel_data),
    Method("copyFromChannel", 2, copy_from_channel),
    Method("copyToChannel", 2, copy_to_channel),
]);
