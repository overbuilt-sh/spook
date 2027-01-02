//! Encoders and decoders for scripts: <https://w3c.github.io/webcodecs/>
//!
//! Known gaps: pictures are only encoded as VP8 and sound as Opus, with up to two
//! speakers and no transparency. Decoders give pictures of eight bits. H.264 comes
//! in the order of the stream, which is not that of the pictures if there are any
//! that need later ones. Pictures of files are red, green and blue, whatever the
//! file has.

mod chunk;
mod codec;
mod color;
mod config;
mod format;
mod frame;
mod image;
mod machines;
mod sound;

pub use chunk::{AUDIO as AUDIO_CHUNK, Chunk, VIDEO as VIDEO_CHUNK};
pub use codec::{AUDIO_DECODER, AUDIO_ENCODER, VIDEO_DECODER, VIDEO_ENCODER};
pub use color::COLOR_SPACE;
pub use frame::{Frame, Holder as FrameHolder, VIDEO_FRAME, source as frame_source};
pub use image::{IMAGE_DECODER, TRACK as IMAGE_TRACK, TRACK_LIST as IMAGE_TRACKS};
pub use sound::{AUDIO_DATA, Holder as SoundHolder, Sound};

use crate::html::structured_clone::cluster;
use crate::webidl::Cx;
use spook_js::{JsResult, Memory, ObjectId, Shape, Value};

/// What can be copied for other windows and workers of a page.
#[derive(Clone, Debug)]
pub enum Media {
    Chunk(Chunk),
    Frame(Box<Frame>),
    Sound(Sound),
}

impl Media {
    /// What an object has, if it is one of these. Closed ones have nothing to copy.
    pub fn of(cx: &mut Cx, value: Value) -> JsResult<Option<Self>> {
        if let Some(chunk) = cx.state_of::<Chunk>(value) {
            return Ok(Some(Self::Chunk((*chunk).clone())));
        }
        let found = if let Some(holder) = cx.state_of::<FrameHolder>(value) {
            holder.get().map(|frame| Self::Frame(Box::new(frame)))
        } else if let Some(holder) = cx.state_of::<SoundHolder>(value) {
            holder.get().map(Self::Sound)
        } else {
            return Ok(None);
        };
        match found {
            Some(media) => Ok(Some(media)),
            None => cx.throw("DataCloneError", "It is closed"),
        }
    }

    /// Whether objects of this kind can move, even if this one is closed.
    pub fn can_move(cx: &Cx, value: Value) -> bool {
        cx.state_of::<FrameHolder>(value).is_some() || cx.state_of::<SoundHolder>(value).is_some()
    }

    pub fn is_open(cx: &Cx, value: Value) -> bool {
        cx.state_of::<FrameHolder>(value).is_some_and(|holder| holder.get().is_some())
            || cx.state_of::<SoundHolder>(value).is_some_and(|holder| holder.get().is_some())
    }

    /// Takes what an object has, and closes it.
    pub fn take(cx: &Cx, value: Value) -> Option<Self> {
        if let Some(holder) = cx.state_of::<FrameHolder>(value) {
            return holder.take().map(|frame| Self::Frame(Box::new(frame)));
        }
        cx.state_of::<SoundHolder>(value)?.take().map(Self::Sound)
    }

    /// The object for it in another place, if that is in the same agent cluster.
    pub fn open(self, cx: &mut Cx, home: &str) -> JsResult {
        let is_known = matches!(cx.world.scope, "Window" | "DedicatedWorkerGlobalScope");
        if !is_known || home != cluster(cx) {
            return cx.throw("DataCloneError", "Pictures and sound cannot go this far");
        }
        match self {
            Self::Chunk(chunk) => chunk.object(cx),
            Self::Frame(frame) => frame.object(cx),
            Self::Sound(sound) => sound.object(cx),
        }
    }
}

fn required(cx: &mut Cx, dict: Option<ObjectId>, name: &str) -> JsResult {
    match cx.member(dict, name)? {
        Some(value) => Ok(value),
        None => cx.type_error(&format!("There is no {name}")),
    }
}

/// `[EnforceRange] unsigned long`
fn ulong(cx: &mut Cx, value: Value) -> JsResult<u32> {
    match u32::try_from(cx.whole(value)?) {
        Ok(number) => Ok(number),
        Err(_) => cx.type_error("The number is out of range"),
    }
}

/// `[EnforceRange] long long`
fn signed(cx: &mut Cx, value: Value) -> JsResult<i64> {
    let number = cx.finite(value)?.trunc();
    if number.abs() > 9_007_199_254_740_991.0 {
        return cx.type_error("The number is out of range");
    }
    Ok(number as i64)
}

fn duration(cx: &mut Cx, dict: Option<ObjectId>) -> JsResult<Option<u64>> {
    let duration = cx.member(dict, "duration")?;
    Ok(duration.map(|value| cx.whole(value)).transpose()?.map(|it| it as u64))
}

/// One of the values of an enumeration.
fn word(cx: &mut Cx, value: Value, name: &str, known: &[&'static str]) -> JsResult<&'static str> {
    let text = cx.text(value)?;
    match known.iter().find(|it| **it == text) {
        Some(word) => Ok(*word),
        None => cx.type_error(&format!("That is no {name}")),
    }
}

/// A value of an enumeration in a dictionary, or the first one.
fn choice(cx: &mut Cx, dict: Option<ObjectId>, name: &str, known: &[&'static str]) -> JsResult<&'static str> {
    match cx.member(dict, name)? {
        Some(value) => word(cx, value, name, known),
        None => Ok(known[0]),
    }
}

/// Memory that a script wants something in.
struct Out {
    memory: Memory,
    start: usize,
    length: usize,
}

impl Out {
    fn write(&self, write: impl FnOnce(&mut [u8])) {
        self.memory.write(|bytes| {
            if let Some(bytes) = bytes.get_mut(self.start..self.start + self.length) {
                write(bytes);
            }
        });
    }
}

fn out(cx: &mut Cx, index: usize) -> JsResult<Out> {
    let value = cx.arg(index);
    match cx.vm.buffer_source_range(value) {
        Some((memory, start, length)) => Ok(Out { memory, start, length }),
        None => cx.type_error("The destination is not a buffer"),
    }
}

/// The memory that a dictionary has as its `data`, and the buffers that go away with
/// it.
struct Given {
    data: Value,
    transfer: Vec<ObjectId>,
}

impl Given {
    /// Scripts may run in here, so sizes only count after this.
    fn read(cx: &mut Cx, data: Value, init: Option<ObjectId>) -> JsResult<Self> {
        if cx.vm.buffer_source_range(data).is_none() {
            return cx.type_error("The data are not a buffer");
        }
        Self::with(cx, data, init)
    }

    /// The same for data that may be something else.
    fn with(cx: &mut Cx, data: Value, init: Option<ObjectId>) -> JsResult<Self> {
        let mut transfer = Vec::new();
        if let Some(list) = cx.member(init, "transfer")? {
            if !list.is_object() {
                return cx.type_error("The transfer is not a list");
            }
            for value in cx.vm.values_of(list)? {
                match value.as_object().filter(|it| matches!(cx.vm.shape(*it), Shape::ArrayBuffer)) {
                    Some(buffer) if !cx.vm.is_shared_buffer(buffer) => transfer.push(buffer),
                    _ => return cx.type_error("Only an ArrayBuffer can be given away"),
                }
                cx.hold(&[value]);
            }
        }
        Ok(Self { data, transfer })
    }

    /// Whether all of the buffers can go away.
    fn check(&self, cx: &mut Cx) -> JsResult<()> {
        for (index, buffer) in self.transfer.iter().enumerate() {
            if self.transfer[..index].contains(buffer) {
                return cx.throw("DataCloneError", "A buffer is there twice");
            }
            if cx.vm.is_detached((*buffer).into()) || !cx.vm.is_detachable_buffer(*buffer) {
                return cx.throw("DataCloneError", "A buffer cannot be given away");
            }
        }
        Ok(())
    }

    fn length(&self, cx: &Cx) -> usize {
        cx.vm.buffer_source_range(self.data).map_or(0, |(.., length)| length)
    }

    fn bytes(&self, cx: &Cx) -> Vec<u8> {
        cx.vm.buffer_source_bytes(self.data).unwrap_or_default()
    }

    fn detach(&self, cx: &mut Cx) {
        self.transfer.iter().for_each(|buffer| cx.vm.detach_array_buffer(*buffer));
    }
}
