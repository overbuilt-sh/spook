//! <https://encoding.spec.whatwg.org/#interface-textdecoderstream> and
//! <https://encoding.spec.whatwg.org/#interface-textencoderstream>

use super::transform::{self, Transformer, create, sides};
use crate::html::encoding::{TextDecoder, new_bytes};
use crate::webidl::Member::Get;
use crate::webidl::{Cx, Interface, Member, State, interface};
use spook_js::{JsResult, Tracer, Value};
use std::cell::Cell;
use std::rc::Rc;

/// The first half of a character that was at the end of a chunk.
pub type Encode = Cell<Option<u16>>;
pub type Decode = TextDecoder;

/// An object around a transform.
struct Text {
    transform: Value,
    decoder: Option<Rc<Decode>>,
}

impl State for Text {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.transform);
    }
}

pub fn encode(cx: &mut Cx, stream: Value, half: &Encode, chunk: Value) -> JsResult {
    let text = cx.vm.to_js_string(chunk)?;
    let mut units: Vec<u16> = half.take().into_iter().chain(text.units()).collect();
    half.set(units.pop_if(|unit| (0xD800..0xDC00).contains(unit)));
    enqueue_bytes(cx, stream, String::from_utf16_lossy(&units))
}

pub fn flush_encoder(cx: &mut Cx, stream: Value, half: &Encode) -> JsResult {
    let rest = if half.take().is_some() { "\u{FFFD}" } else { "" };
    enqueue_bytes(cx, stream, rest.to_owned())
}

fn enqueue_bytes(cx: &mut Cx, stream: Value, text: String) -> JsResult {
    if !text.is_empty() {
        let chunk = new_bytes(cx, text.into_bytes())?;
        transform::enqueue(cx, stream, chunk)?;
    }
    Ok(Value::Undefined)
}

pub fn decode(cx: &mut Cx, stream: Value, decoder: &Decode, chunk: Value) -> JsResult {
    let Some(bytes) = cx.vm.buffer_source_bytes(chunk) else {
        return cx.type_error("The chunk is not a buffer");
    };
    enqueue_text(cx, stream, decoder, &bytes, true)
}

pub fn flush_decoder(cx: &mut Cx, stream: Value, decoder: &Decode) -> JsResult {
    enqueue_text(cx, stream, decoder, &[], false)
}

fn enqueue_text(cx: &mut Cx, stream: Value, decoder: &Decode, bytes: &[u8], goes_on: bool) -> JsResult {
    let text = decoder.decode(cx, bytes, goes_on)?;
    if !text.is_empty() {
        let text = cx.vm.new_string(&text);
        transform::enqueue(cx, stream, text)?;
    }
    Ok(Value::Undefined)
}

fn readable(cx: &mut Cx) -> JsResult {
    let transform = cx.state::<Text>()?.transform;
    Ok(sides(cx, transform).0)
}

fn writable(cx: &mut Cx) -> JsResult {
    let transform = cx.state::<Text>()?.transform;
    Ok(sides(cx, transform).1)
}

fn decoder(cx: &mut Cx) -> JsResult<Rc<Decode>> {
    match &cx.state::<Text>()?.decoder {
        Some(decoder) => Ok(decoder.clone()),
        None => cx.type_error("Illegal invocation"),
    }
}

/// Makes the object that is being constructed one with both sides of this.
pub fn around(cx: &mut Cx, transformer: Transformer) -> JsResult {
    let transform = create(cx, transformer)?;
    cx.construct(Text { transform, decoder: None })
}

/// <https://streams.spec.whatwg.org/#generictransformstream>
pub const SIDES: &[Member] = &[Get("readable", readable), Get("writable", writable)];

pub const TEXT_ENCODER_STREAM: Interface = interface("TextEncoderStream")
    .everywhere()
    .constructor(0, |cx| around(cx, Transformer::Encode(Rc::default())))
    .members(&[Get("encoding", |cx| cx.new_string("utf-8"))])
    .mixins(&[SIDES]);

pub const TEXT_DECODER_STREAM: Interface = interface("TextDecoderStream")
    .everywhere()
    .constructor(0, |cx| {
        let decoder = Rc::new(TextDecoder::from_arguments(cx)?);
        let transform = create(cx, Transformer::Decode(decoder.clone()))?;
        cx.construct(Text { transform, decoder: Some(decoder) })
    })
    .members(&[
        Get("encoding", |cx| {
            let name = decoder(cx)?.name();
            cx.new_string(&name)
        }),
        Get("fatal", |cx| Ok(decoder(cx)?.fatal.into())),
        Get("ignoreBOM", |cx| Ok(decoder(cx)?.ignore_bom.into())),
        Get("readable", readable),
        Get("writable", writable),
    ]);
