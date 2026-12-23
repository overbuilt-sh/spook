//! <https://encoding.spec.whatwg.org/#api> and base64 from
//! <https://html.spec.whatwg.org/multipage/webappapis.html#atob>

use super::structured_clone::new_buffer;
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_encoding::{Decoder, Encoding};
use spook_js::{JsResult, JsString, Value};
use std::cell::{Cell, RefCell};

pub fn new_bytes(cx: &mut Cx, bytes: Vec<u8>) -> JsResult {
    let length = bytes.len();
    let buffer = new_buffer(cx, bytes)?.as_object();
    Ok(buffer.map_or(Value::Undefined, |buffer| cx.vm.new_view("Uint8Array", buffer, 0, length).into()))
}

pub const TEXT_ENCODER: Interface =
    interface("TextEncoder").everywhere().constructor(0, |cx| cx.construct(())).members(&[
        Get("encoding", |cx| cx.new_string("utf-8")),
        Method("encode", 0, |cx| {
            let text = cx.string_or(0, "")?;
            new_bytes(cx, text.into_bytes())
        }),
        Method("encodeInto", 2, |cx| {
            let (text, target) = (cx.string(0)?, cx.arg(1));
            let is_bytes = target
                .as_object()
                .is_some_and(|o| matches!(cx.vm.shape(o), spook_js::Shape::View("Uint8Array", ..)));
            let Some((memory, start, length)) = cx.vm.buffer_source_range(target).filter(|_| is_bytes) else {
                return cx.type_error("The target is not a Uint8Array");
            };
            let end = (0..=length.min(text.len())).rev().find(|end| text.is_char_boundary(*end)).unwrap_or(0);
            memory.borrow_mut()[start..start + end].copy_from_slice(&text.as_bytes()[..end]);
            let result = cx.vm.new_object();
            cx.put(result, "read", crate::dom::text::length(&text[..end]).into());
            cx.put(result, "written", end.into());
            Ok(result.into())
        }),
    ]);

pub struct TextDecoder {
    encoding: Encoding,
    pub fatal: bool,
    pub ignore_bom: bool,
    decoder: RefCell<Decoder>,
    /// Whether the text began already, so that a byte order mark is none.
    has_begun: Cell<bool>,
}

impl State for TextDecoder {}

impl TextDecoder {
    pub fn new(encoding: Encoding, fatal: bool, ignore_bom: bool) -> Self {
        let decoder = RefCell::new(Decoder::new(encoding, fatal));
        Self { encoding, fatal, ignore_bom, decoder, has_begun: Cell::new(false) }
    }

    /// What a constructor gets: a label and options.
    pub fn from_arguments(cx: &mut Cx) -> JsResult<Self> {
        let label = cx.string_or(0, "utf-8")?;
        let options = cx.dict(1)?;
        let (fatal, ignore_bom) = (cx.member_bool(options, "fatal")?, cx.member_bool(options, "ignoreBOM")?);
        let known = Encoding::from_label(&label).filter(|encoding| *encoding != Encoding::Replacement);
        let Some(encoding) = known else {
            return Err(spook_js::Error::Exception(
                cx.vm.new_error_named("RangeError", &format!("The encoding '{label}' is not known")).into(),
            ));
        };
        Ok(Self::new(encoding, fatal, ignore_bom))
    }

    pub fn name(&self) -> String {
        self.encoding.name().to_ascii_lowercase()
    }

    /// The text of a piece, after which others may come.
    pub fn decode(&self, cx: &mut Cx, bytes: &[u8], goes_on: bool) -> JsResult<String> {
        let text = self.decoder.borrow_mut().decode(bytes, !goes_on);
        let has_begun = self.has_begun.get();
        self.has_begun.set(goes_on && text.as_ref().is_some_and(|text| has_begun || !text.is_empty()));
        let Some(mut text) = text else { return cx.type_error("The bytes are not valid in this encoding") };
        let has_marks = matches!(self.encoding, Encoding::Utf8 | Encoding::Utf16Le | Encoding::Utf16Be);
        if has_marks && !has_begun && !self.ignore_bom && text.starts_with('\u{FEFF}') {
            text.remove(0);
        }
        Ok(text)
    }
}

pub const TEXT_DECODER: Interface = interface("TextDecoder")
    .everywhere()
    .constructor(0, |cx| {
        let decoder = TextDecoder::from_arguments(cx)?;
        cx.construct(decoder)
    })
    .members(&[
        Get("encoding", |cx| {
            let name = cx.state::<TextDecoder>()?.name();
            cx.new_string(&name)
        }),
        Get("fatal", |cx| Ok(cx.state::<TextDecoder>()?.fatal.into())),
        Get("ignoreBOM", |cx| Ok(cx.state::<TextDecoder>()?.ignore_bom.into())),
        Method("decode", 0, |cx| {
            let state = cx.state::<TextDecoder>()?;
            let bytes = if cx.has(0) { cx.vm.buffer_source_bytes(cx.arg(0)) } else { Some(Vec::new()) };
            let Some(bytes) = bytes else { return cx.type_error("The argument is not a buffer") };
            let options = cx.dict(1)?;
            let goes_on = cx.member_bool(options, "stream")?;
            let text = state.decode(cx, &bytes, goes_on)?;
            cx.new_string(&text)
        }),
    ]);

// Base64.

const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn to_base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let bits = group.iter().fold(0u32, |bits, b| bits << 8 | u32::from(*b)) << (8 * (3 - group.len()));
        for place in 0..4 {
            if place <= group.len() {
                out.push(char::from(DIGITS[(bits >> (18 - 6 * place) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// <https://infra.spec.whatwg.org/#forgiving-base64-decode>
pub fn from_base64(text: &str) -> Option<Vec<u8>> {
    let mut digits: Vec<u8> =
        text.bytes().filter(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 12)).collect();
    if digits.len().is_multiple_of(4) {
        for _ in 0..2 {
            digits.pop_if(|b| *b == b'=');
        }
    }
    if digits.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(digits.len() * 3 / 4);
    for group in digits.chunks(4) {
        let mut bits = 0u32;
        for digit in group {
            bits = bits << 6 | DIGITS.iter().position(|d| d == digit)? as u32;
        }
        bits <<= 6 * (4 - group.len());
        out.extend(&bits.to_be_bytes()[1..group.len()]);
    }
    Some(out)
}

pub fn btoa(cx: &mut Cx) -> JsResult {
    let text = cx.vm.to_js_string(cx.arg(0))?;
    let bytes: Result<Vec<u8>, _> = text.units().map(u8::try_from).collect();
    match bytes {
        Ok(bytes) => cx.new_string(&to_base64(&bytes)),
        Err(_) => cx.throw("InvalidCharacterError", "The text has characters above U+00FF"),
    }
}

pub fn atob(cx: &mut Cx) -> JsResult {
    let text = cx.string(0)?;
    match from_base64(&text) {
        Some(bytes) => Ok(cx.vm.new_js_string(JsString::from_latin1(&bytes))),
        None => cx.throw("InvalidCharacterError", "The text is not base64"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_goes_both_ways() {
        for (plain, coded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg==")]
        {
            assert_eq!(to_base64(plain.as_bytes()), coded);
            assert_eq!(from_base64(coded).as_deref(), Some(plain.as_bytes()));
        }
        assert_eq!(from_base64("Zg"), Some(b"f".to_vec()));
        assert_eq!(from_base64("Z"), None);
        assert_eq!(from_base64("Zg="), None);
    }
}
