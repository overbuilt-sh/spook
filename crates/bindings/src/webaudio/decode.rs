//! Decodes whole files:
//! <https://webaudio.github.io/web-audio-api/#dom-baseaudiocontext-decodeaudiodata>

use super::{Context, buffer, later, living};
use crate::jobs;
use crate::streams;
use crate::webidl::Cx;
use spook_js::{JsResult, Shape, Value};
use spook_webaudio::MOST_SAMPLES;

/// A callback that may be missing or null.
fn callback(cx: &mut Cx, index: usize) -> JsResult {
    if cx.arg(index).is_nullish() { Ok(Value::Undefined) } else { cx.function(index) }
}

/// Rejects a promise, and tells a callback of it.
fn fail(cx: &mut Cx, promise: Value, callback: Value, error: Value) {
    streams::reject(cx, promise, error);
    if !callback.is_undefined() {
        cx.call_back(callback, Value::Undefined, &[error]);
    }
}

pub fn decode(cx: &mut Cx) -> JsResult {
    let context = living(cx)?;
    let data = match cx.arg(0) {
        Value::Object(object)
            if matches!(cx.vm.shape(object), Shape::ArrayBuffer) && !cx.vm.is_shared_buffer(object) =>
        {
            object
        }
        _ => return cx.type_error("The argument is not an ArrayBuffer"),
    };
    let (on_success, on_error) = (callback(cx, 1)?, callback(cx, 2)?);
    let promise = streams::new_promise(cx);
    // This takes the bytes away from scripts, unless someone else has done so.
    let bytes = if cx.vm.is_detached(data.into()) { None } else { cx.vm.transfer_array_buffer(data).ok() };
    let Some(bytes) = bytes.and_then(|taken| cx.vm.buffer_source_bytes(taken.into())) else {
        let error = cx.new_exception("DataCloneError", "The ArrayBuffer has no content to take");
        streams::reject(cx, promise, error);
        if !on_error.is_undefined() {
            later(cx, &context, &[on_error, error], |cx, _, values| {
                cx.call_back(values[0], Value::Undefined, &[values[1]]);
            });
        }
        return Ok(promise);
    };
    let rate = context.rate;
    let work = move || spook_media::decode_whole(&bytes, f64::from(rate), MOST_SAMPLES);
    jobs::start(cx, vec![promise, on_success, on_error], work, move |cx, values, result| {
        let [promise, on_success, on_error] = [values[0], values[1], values[2]];
        let samples = match result {
            Some(Ok(samples)) => samples,
            // A decoder that panicked could not make sense of it either.
            other => {
                let why = other.and_then(Result::err).map_or("it is broken", |broken| broken.0);
                let error = cx.new_exception("EncodingError", &format!("The file cannot be decoded: {why}"));
                return fail(cx, promise, on_error, error);
            }
        };
        let Ok(buffer) = buffer::filled(cx, samples, rate) else { return };
        cx.hold(&[buffer]);
        streams::resolve(cx, promise, buffer);
        if !on_success.is_undefined() {
            cx.call_back(on_success, Value::Undefined, &[buffer]);
        }
    });
    Ok(promise)
}
