//! Base64 and hexadecimal text for `Uint8Array`.

use super::*;
use crate::heap::{ElementType, View};
use crate::vm::ErrorKind;

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URL_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

pub(super) fn set_up(vm: &mut Vm) {
    let (constructor, prototype) = (vm.intrinsics().uint8_array, vm.intrinsics().uint8_array_prototype);
    vm.methods(
        constructor,
        &[
            ("fromBase64", 1, |vm, call| {
                let (text, options) = decode_arguments(vm, call, 1)?;
                let decoded = from_base64(&text, options, usize::MAX);
                finish(vm, &decoded)?;
                Ok(vm.new_uint8_array(decoded.bytes).into())
            }),
            ("fromHex", 1, |vm, call| {
                let text = text_argument(vm, call)?;
                let decoded = from_hex(&text, usize::MAX);
                finish(vm, &decoded)?;
                Ok(vm.new_uint8_array(decoded.bytes).into())
            }),
        ],
    );
    vm.methods(
        prototype,
        &[
            ("setFromBase64", 1, |vm, call| {
                this_view(vm, call, true)?;
                let (text, options) = decode_arguments(vm, call, 1)?;
                let (view, length) = this_view(vm, call, true)?;
                let decoded = from_base64(&text, options, length);
                store(vm, &view, decoded)
            }),
            ("setFromHex", 1, |vm, call| {
                this_view(vm, call, true)?;
                let text = text_argument(vm, call)?;
                let (view, length) = this_view(vm, call, true)?;
                let decoded = from_hex(&text, length);
                store(vm, &view, decoded)
            }),
            ("toBase64", 0, to_base64),
            ("toHex", 0, |vm, call| {
                let bytes = bytes(vm, call)?;
                let digits = b"0123456789abcdef";
                let text: Vec<u8> = bytes
                    .iter()
                    .flat_map(|b| [digits[usize::from(b >> 4)], digits[usize::from(b & 15)]])
                    .collect();
                Ok(vm.new_js_string(JsString::from_latin1(&text)))
            }),
        ],
    );
}

/// The receiver and its length. Without `in_bounds`, a detached one passes with length 0.
fn this_view(vm: &mut Vm, call: &Call, writes: bool) -> JsResult<(View, usize)> {
    if let Value::Object(id) = call.this()
        && let Kind::TypedArray(view) = &vm.heap[id].kind
        && view.element == ElementType::U8
    {
        let view = **view;
        if writes && vm.buffer(view.buffer).is_some_and(|b| b.is_immutable) {
            return vm.throw_type("The typed array is immutable");
        }
        return Ok((view, vm.view_length(&view).unwrap_or(0)));
    }
    vm.throw_type("this is not a Uint8Array.")
}

fn require_in_bounds(vm: &mut Vm, view: &View) -> JsResult<()> {
    if vm.view_length(view).is_none() {
        return vm.throw_type("The typed array is detached or out of bounds");
    }
    Ok(())
}

fn bytes(vm: &mut Vm, call: &Call) -> JsResult<Vec<u8>> {
    let (view, _) = this_view(vm, call, false)?;
    require_in_bounds(vm, &view)?;
    let length = vm.view_length(&view).unwrap_or(0);
    let bytes = vm.buffer_bytes(view.buffer).map(|b| b.borrow()[view.offset..view.offset + length].to_vec());
    Ok(bytes.unwrap_or_default())
}

fn text_argument(vm: &mut Vm, call: &Call) -> JsResult<JsString> {
    match call.arg(vm, 0) {
        Value::String(text) => Ok(vm.heap.string(text)),
        _ => vm.throw_type("The argument must be a string"),
    }
}

fn options(vm: &mut Vm, value: Value) -> JsResult<Option<ObjectId>> {
    match value {
        Value::Undefined => Ok(None),
        Value::Object(options) => Ok(Some(options)),
        _ => vm.throw_type("The options must be an object"),
    }
}

/// A string option, which is `None` if it is missing.
fn option(vm: &mut Vm, options: Option<ObjectId>, name: &str) -> JsResult<Option<String>> {
    let Some(options) = options else { return Ok(None) };
    let key = vm.heap.intern(&JsString::from(name));
    match vm.get(options, key)? {
        Value::Undefined => Ok(None),
        Value::String(text) => Ok(Some(vm.heap.string(text).to_string())),
        _ => vm.throw_type(&format!("The option {name} must be a string")),
    }
}

fn is_url_alphabet(vm: &mut Vm, options: Option<ObjectId>) -> JsResult<bool> {
    match option(vm, options, "alphabet")?.as_deref() {
        None | Some("base64") => Ok(false),
        Some("base64url") => Ok(true),
        _ => vm.throw_type("The alphabet must be 'base64' or 'base64url'"),
    }
}

fn to_base64(vm: &mut Vm, call: &Call) -> JsResult {
    this_view(vm, call, false)?;
    let options = options(vm, call.arg(vm, 0))?;
    let alphabet = if is_url_alphabet(vm, options)? { URL_ALPHABET } else { ALPHABET };
    let mut omit_padding = false;
    if let Some(options) = options {
        let key = vm.heap.intern(&JsString::from("omitPadding"));
        let value = vm.get(options, key)?;
        omit_padding = vm.to_boolean(value);
    }
    let bytes = bytes(vm, call)?;
    let mut text = Vec::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let bits = chunk.iter().fold(0u32, |bits, b| bits << 8 | u32::from(*b)) << (8 * (3 - chunk.len()));
        for index in 0..4 {
            if index <= chunk.len() {
                text.push(alphabet[(bits >> (18 - 6 * index) & 63) as usize]);
            } else if !omit_padding {
                text.push(b'=');
            }
        }
    }
    Ok(vm.new_js_string(JsString::from_latin1(&text)))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LastChunk {
    Loose,
    Strict,
    StopBeforePartial,
}

fn decode_arguments(vm: &mut Vm, call: &Call, at: usize) -> JsResult<(JsString, (bool, LastChunk))> {
    let text = text_argument(vm, call)?;
    let options = options(vm, call.arg(vm, at))?;
    let url = is_url_alphabet(vm, options)?;
    let last = match option(vm, options, "lastChunkHandling")?.as_deref() {
        None | Some("loose") => LastChunk::Loose,
        Some("strict") => LastChunk::Strict,
        Some("stop-before-partial") => LastChunk::StopBeforePartial,
        _ => return vm.throw_type("Invalid lastChunkHandling"),
    };
    Ok((text, (url, last)))
}

/// What could be decoded, up to an error if there was one.
#[derive(Default)]
struct Decoded {
    bytes: Vec<u8>,
    read: usize,
    failed: bool,
}

fn finish(vm: &mut Vm, decoded: &Decoded) -> JsResult<()> {
    if decoded.failed { vm.throw(ErrorKind::Syntax, "The text is not correctly encoded") } else { Ok(()) }
}

/// Writes what was decoded even if there was an error after it.
fn store(vm: &mut Vm, view: &View, decoded: Decoded) -> JsResult {
    require_in_bounds(vm, view)?;
    if let Some(bytes) = vm.buffer_bytes(view.buffer) {
        bytes.borrow_mut()[view.offset..view.offset + decoded.bytes.len()].copy_from_slice(&decoded.bytes);
    }
    finish(vm, &decoded)?;
    let result = vm.new_object();
    vm.put_value(result, "read", Value::from(decoded.read));
    vm.put_value(result, "written", Value::from(decoded.bytes.len()));
    Ok(result.into())
}

/// `FromBase64`
fn from_base64(text: &JsString, (url, last): (bool, LastChunk), max: usize) -> Decoded {
    let alphabet = if url { URL_ALPHABET } else { ALPHABET };
    let mut out = Decoded::default();
    if max == 0 {
        return out;
    }
    let mut chunk: Vec<u8> = Vec::new();
    let mut at = 0;
    let skip_space = |mut at: usize| {
        while let Some(9 | 10 | 12 | 13 | 32) = text.at(at) {
            at += 1;
        }
        at
    };
    let fail = |mut out: Decoded| {
        out.failed = true;
        out
    };
    // The bytes of an incomplete chunk; its unused bits must be zero in strict mode.
    let partial = |chunk: &[u8]| {
        let bits = chunk.iter().fold(0u32, |bits, d| bits << 6 | u32::from(*d)) << (6 * (4 - chunk.len()));
        let bytes = bits.to_be_bytes();
        let count = chunk.len() - 1;
        let is_clean = bytes[1 + count..].iter().all(|b| *b == 0);
        (bytes[1..1 + count].to_vec(), is_clean)
    };
    loop {
        at = skip_space(at);
        let Some(unit) = text.at(at) else {
            if !chunk.is_empty() {
                match last {
                    LastChunk::StopBeforePartial => return out,
                    LastChunk::Loose if chunk.len() > 1 => out.bytes.extend(partial(&chunk).0),
                    _ => return fail(out),
                }
            }
            out.read = text.len();
            return out;
        };
        at += 1;
        if unit == u16::from(b'=') {
            if chunk.len() < 2 {
                return fail(out);
            }
            at = skip_space(at);
            if chunk.len() == 2 {
                match text.at(at) {
                    None if last == LastChunk::StopBeforePartial => return out,
                    Some(0x3D) => at = skip_space(at + 1),
                    _ => return fail(out),
                }
            }
            let (bytes, is_clean) = partial(&chunk);
            if at < text.len() || (last == LastChunk::Strict && !is_clean) {
                return fail(out);
            }
            out.bytes.extend(bytes);
            out.read = text.len();
            return out;
        }
        let digit = alphabet.iter().position(|c| u16::from(*c) == unit);
        let Some(digit) = digit else { return fail(out) };
        let left = max - out.bytes.len();
        if (left == 1 && chunk.len() == 2) || (left == 2 && chunk.len() == 3) {
            return out;
        }
        chunk.push(digit as u8);
        if chunk.len() == 4 {
            let bits = chunk.iter().fold(0u32, |bits, d| bits << 6 | u32::from(*d));
            out.bytes.extend_from_slice(&bits.to_be_bytes()[1..]);
            chunk.clear();
            out.read = at;
            if out.bytes.len() == max {
                return out;
            }
        }
    }
}

fn from_hex(text: &JsString, max: usize) -> Decoded {
    let mut out = Decoded::default();
    if !text.len().is_multiple_of(2) {
        out.failed = true;
        return out;
    }
    while out.read < text.len() && out.bytes.len() < max {
        let digit = |at| text.at(at).and_then(|u| char::from_u32(u32::from(u))?.to_digit(16));
        let (Some(high), Some(low)) = (digit(out.read), digit(out.read + 1)) else {
            out.failed = true;
            return out;
        };
        out.bytes.push((high * 16 + low) as u8);
        out.read += 2;
    }
    out
}
