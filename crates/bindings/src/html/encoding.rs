//! <https://encoding.spec.whatwg.org/#api> and base64 from
//! <https://html.spec.whatwg.org/multipage/webappapis.html#atob>
//!
//! Only UTF-8, UTF-16 and windows-1252 are known.

use super::structured_clone::new_buffer;
use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, JsString};
use std::cell::{Cell, RefCell};

pub fn new_bytes(cx: &mut Cx, bytes: Vec<u8>) -> JsResult {
    let buffer = new_buffer(cx, bytes)?;
    let constructor = cx.vm.builtin("Uint8Array")?;
    cx.vm.construct_object(constructor, &[buffer])
}

pub const TEXT_ENCODER: Interface =
    interface("TextEncoder").constructor(0, |cx| cx.construct(())).members(&[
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
    Windows1252,
}

impl Encoding {
    /// <https://encoding.spec.whatwg.org/#concept-encoding-get>
    pub fn from_label(label: &str) -> Option<Self> {
        let label = label.trim_matches(|c: char| c.is_ascii_whitespace()).to_ascii_lowercase();
        Some(match label.as_str() {
            "unicode-1-1-utf-8" | "unicode11utf8" | "unicode20utf8" | "utf-8" | "utf8"
            | "x-unicode20utf8" => Self::Utf8,
            "csunicode" | "iso-10646-ucs-2" | "ucs-2" | "unicode" | "unicodefeff" | "utf-16" | "utf-16le" => {
                Self::Utf16Le
            }
            "unicodefffe" | "utf-16be" => Self::Utf16Be,
            "ansi_x3.4-1968" | "ascii" | "cp1252" | "cp819" | "csisolatin1" | "ibm819" | "iso-8859-1"
            | "iso-ir-100" | "iso8859-1" | "iso88591" | "iso_8859-1" | "iso_8859-1:1987" | "l1"
            | "latin1" | "us-ascii" | "windows-1252" | "x-cp1252" => Self::Windows1252,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Utf8 => "utf-8",
            Self::Utf16Le => "utf-16le",
            Self::Utf16Be => "utf-16be",
            Self::Windows1252 => "windows-1252",
        }
    }
}

struct Decoder {
    encoding: Encoding,
    fatal: bool,
    ignore_bom: bool,
    /// Bytes of a character that is not complete yet.
    rest: RefCell<Vec<u8>>,
    seen_start: Cell<bool>,
}

impl State for Decoder {}

pub const TEXT_DECODER: Interface = interface("TextDecoder")
    .constructor(0, |cx| {
        let label = cx.string_or(0, "utf-8")?;
        let options = cx.dict(1)?;
        let (fatal, ignore_bom) = (cx.member_bool(options, "fatal")?, cx.member_bool(options, "ignoreBOM")?);
        let Some(encoding) = Encoding::from_label(&label) else {
            return Err(spook_js::Error::Exception(
                cx.vm.new_error_named("RangeError", &format!("The encoding '{label}' is not known")).into(),
            ));
        };
        let (rest, seen_start) = (RefCell::default(), Cell::new(false));
        cx.construct(Decoder { encoding, fatal, ignore_bom, rest, seen_start })
    })
    .members(&[
        Get("encoding", |cx| {
            let name = cx.state::<Decoder>()?.encoding.name();
            cx.new_string(name)
        }),
        Get("fatal", |cx| Ok(cx.state::<Decoder>()?.fatal.into())),
        Get("ignoreBOM", |cx| Ok(cx.state::<Decoder>()?.ignore_bom.into())),
        Method("decode", 0, |cx| {
            let decoder = cx.state::<Decoder>()?;
            let options = cx.dict(1)?;
            let stream = cx.member_bool(options, "stream")?;
            let mut bytes = decoder.rest.take();
            if cx.has(0) {
                match cx.vm.buffer_source_bytes(cx.arg(0)) {
                    Some(new) => bytes.extend(new),
                    None => return cx.type_error("The argument is not a buffer"),
                }
            }
            let (mut text, rest) = match decode(decoder.encoding, &bytes, stream, decoder.fatal) {
                Some(result) => result,
                None => {
                    decoder.seen_start.set(false);
                    return cx.type_error("The bytes are not valid in this encoding");
                }
            };
            if !decoder.seen_start.get() && !text.is_empty() {
                if !decoder.ignore_bom && text.starts_with('\u{FEFF}') {
                    text.remove(0);
                }
                decoder.seen_start.set(true);
            }
            if stream {
                *decoder.rest.borrow_mut() = rest;
            } else {
                decoder.seen_start.set(false);
            }
            cx.new_string(&text)
        }),
    ]);

/// Text and the bytes at the end that need more to follow. `None` for errors
/// if those are fatal.
fn decode(encoding: Encoding, bytes: &[u8], stream: bool, fatal: bool) -> Option<(String, Vec<u8>)> {
    let mut text = String::new();
    match encoding {
        Encoding::Windows1252 => {
            Some((spook_html::decode(&[b"\0", bytes].concat(), Some("latin1"))[1..].to_owned(), Vec::new()))
        }
        Encoding::Utf8 => {
            let mut left = bytes;
            loop {
                match std::str::from_utf8(left) {
                    Ok(valid) => {
                        text.push_str(valid);
                        return Some((text, Vec::new()));
                    }
                    Err(error) => {
                        let (valid, wrong) = left.split_at(error.valid_up_to());
                        text.push_str(&String::from_utf8_lossy(valid));
                        match error.error_len() {
                            None if stream => return Some((text, wrong.to_vec())),
                            _ if fatal => return None,
                            None => {
                                text.push('\u{FFFD}');
                                return Some((text, Vec::new()));
                            }
                            Some(length) => {
                                text.push('\u{FFFD}');
                                left = &wrong[length..];
                            }
                        }
                    }
                }
            }
        }
        Encoding::Utf16Le | Encoding::Utf16Be => {
            let unit = if encoding == Encoding::Utf16Le { u16::from_le_bytes } else { u16::from_be_bytes };
            let (pairs, odd) = bytes.as_chunks::<2>();
            let mut units: Vec<u16> = pairs.iter().map(|pair| unit(*pair)).collect();
            let mut rest = odd.to_vec();
            if stream && units.last().is_some_and(|u| (0xD800..0xDC00).contains(u)) {
                units.pop();
                rest = bytes[units.len() * 2..].to_vec();
            }
            for c in char::decode_utf16(units) {
                match c {
                    Ok(c) => text.push(c),
                    Err(_) if fatal => return None,
                    Err(_) => text.push('\u{FFFD}'),
                }
            }
            if !stream && !rest.is_empty() {
                if fatal {
                    return None;
                }
                text.push('\u{FFFD}');
                rest.clear();
            }
            Some((text, rest))
        }
    }
}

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

    #[test]
    fn decoding_goes_on_in_the_next_chunk() {
        let (text, rest) = decode(Encoding::Utf8, b"a\xE2\x82", true, true).unwrap();
        assert_eq!((text.as_str(), rest.as_slice()), ("a", &b"\xE2\x82"[..]));
        assert_eq!(decode(Encoding::Utf8, b"a\xE2\x82", false, true), None);
    }
}
