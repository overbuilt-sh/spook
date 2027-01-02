//! <https://w3c.github.io/webcodecs/#encodedaudiochunk-interface>

use super::{Given, duration, out, required, signed, word};
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Tracer, Value};
use std::sync::Arc;

/// An `EncodedVideoChunk` or an `EncodedAudioChunk`.
#[derive(Clone, Debug)]
pub struct Chunk {
    pub is_video: bool,
    pub is_key: bool,
    /// In millionths of a second, as all times here.
    pub timestamp: i64,
    pub duration: Option<u64>,
    pub bytes: Arc<[u8]>,
}

impl State for Chunk {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.add_bytes(self.bytes.len());
    }
}

const fn name(is_video: bool) -> &'static str {
    if is_video { "EncodedVideoChunk" } else { "EncodedAudioChunk" }
}

impl Chunk {
    pub fn object(self, cx: &mut Cx) -> JsResult {
        cx.vm.add_external_bytes(self.bytes.len());
        cx.create(name(self.is_video), self)
    }

    /// The one that an argument is.
    pub fn of(cx: &mut Cx, index: usize, is_video: bool) -> JsResult<Self> {
        let value = cx.arg(index);
        match cx.state_of::<Self>(value).filter(|chunk| chunk.is_video == is_video) {
            Some(chunk) => Ok((*chunk).clone()),
            None => cx.type_error(&format!("The argument is not an {}", name(is_video))),
        }
    }
}

fn construct(cx: &mut Cx, is_video: bool) -> JsResult {
    let init = cx.dict(0)?;
    let data = required(cx, init, "data")?;
    let duration = duration(cx, init)?;
    let timestamp = required(cx, init, "timestamp")?;
    let timestamp = signed(cx, timestamp)?;
    let given = Given::read(cx, data, init)?;
    let kind = required(cx, init, "type")?;
    let is_key = word(cx, kind, "type", &["key", "delta"])? == "key";
    given.check(cx)?;
    let bytes = given.bytes(cx).into();
    given.detach(cx);
    cx.construct(Chunk { is_video, is_key, timestamp, duration, bytes })
}

const MEMBERS: &[crate::webidl::Member] = &[
    Get("type", |cx| {
        let is_key = cx.state::<Chunk>()?.is_key;
        cx.new_string(if is_key { "key" } else { "delta" })
    }),
    Get("timestamp", |cx| Ok((cx.state::<Chunk>()?.timestamp as f64).into())),
    Get("duration", |cx| Ok(cx.state::<Chunk>()?.duration.map_or(Value::Null, |it| (it as f64).into()))),
    Get("byteLength", |cx| Ok(cx.state::<Chunk>()?.bytes.len().into())),
    Method("copyTo", 1, |cx| {
        let chunk = cx.state::<Chunk>()?;
        let to = out(cx, 0)?;
        if to.length < chunk.bytes.len() {
            return cx.type_error("The destination is too small");
        }
        to.write(|to| to[..chunk.bytes.len()].copy_from_slice(&chunk.bytes));
        Ok(Value::Undefined)
    }),
];

pub const AUDIO: Interface = interface(name(false))
    .with_dedicated_workers()
    .constructor(1, |cx| construct(cx, false))
    .members(MEMBERS);
pub const VIDEO: Interface =
    interface(name(true)).with_dedicated_workers().constructor(1, |cx| construct(cx, true)).members(MEMBERS);
